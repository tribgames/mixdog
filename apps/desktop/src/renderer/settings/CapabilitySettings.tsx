import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopCapability } from '../../shared/contract';

import { PaneSurfaceGate } from '../PaneSurfaceGate';
import { showDesktopToast, showErrorToast, useErrorToast } from '../notifications';
import { ErrorNotice, errorMessageText, errorSummary } from '../ErrorNotice';
import { t } from '../i18n';
import { createKeyedReadCache } from '../keyed-read-cache';
import { record } from '../record-utils';
import { REMOTE_CONNECTION_READY_EVENT } from '../remote-connection-state';
import { invalidateSidebarReferenceForMutation } from '../sidebar-reference-cache';
import { invalidateSkillCatalogForMutation } from '../composer-skill-mentions';
import { announceSetupChange, subscribeSetupChanges } from '../setup-change-refresh';
import { SettingsConfirmDialog } from './capability-controls';
import {
  type CapabilityApi,
  type CapabilityCategory,
  type CapabilitySettingsProps,
  type PanelContext,
  type SettingsConfirmation,
  EXTENSION_SECTIONS,
  HARNESS_SECTIONS,
  applySectionRefresh,
  getCachedCapabilitySettings,
  refreshCapabilitySections,
  invalidateCapabilitySettings,
  preloadCapabilitySettings,
  outdatedSweepEnded,
} from './capability-data';
import { CategoryPanel } from './capability-panels';
import { useSettingsFeeds } from './capability-settings-hooks';
import { friendlyCapabilityError } from './remote-capability-guard';
import { isHarnessCategory } from './settings-items';
import { errorMessage } from '../editor-pane-session-errors';
import { invokeOrHeld } from '../section-capabilities';
export { getCachedCapabilitySettings, preloadCapabilitySettings } from './capability-data';
export { OAuthControl } from './capability-panels';

type ShownFailure = { summary: string; raw?: string };
const NO_FAILURE: ShownFailure = { summary: '' };

/** A failed settings call for its toast: the cause in the UI language, the raw cause behind its details. */
function shownFailure(reason: unknown): ShownFailure {
  const summary = errorSummary(reason);
  const raw = errorMessageText(reason);
  return raw && raw !== summary ? { summary, raw } : { summary };
}

// Read-only provider probes that can run for most of a minute.
const UNQUEUED_PROBES: ReadonlySet<DesktopCapability> = new Set(['discoverCustomProviderModels', 'testCustomProvider']);

const HARNESS_MUTATIONS: ReadonlySet<DesktopCapability> = new Set([
  'saveHarnessMeta',
  'resetHarnessCategory',
  'saveInstructionFile',
  'resetInstructionFile',
  'saveModelRule',
  'deleteModelRule',
  'saveSystemRule',
  'deleteSystemRule',
  'setInstructionFiles',
  'setOutputStyle',
  'setOrchestrationMode',
  'createWorkflow',
  'saveWorkflowPack',
  'deleteWorkflow',
  'saveAgentDefinition',
  'deleteAgentDefinition',
  'restoreAgentDefinition',
  'resetAgentDefinition',
  'saveLeadPersona',
  'saveLeadAgentBody',
  'saveLeadIdentity',
]);

/** Drops every cache a resolved settings call made untrue. */
function invalidateAfterMutation(api: CapabilityApi, capability: DesktopCapability) {
  // Authoritative completion boundary for every settings mutation: only
  // a resolved call invalidates the sidebar reference keys it makes
  // untrue (provider setup/model catalogs, search route, agents).
  invalidateSidebarReferenceForMutation(capability);
  // The composer's `$` palette, mention highlight and off-skill notice
  // read their own skill catalog; a skill change re-reads it.
  invalidateSkillCatalogForMutation(capability);
  // The next load must re-read past the write instead of adopting a
  // cached or still-running sweep that predates it.
  invalidateCapabilitySettings(api, capability);
}

function showPluginResultToast(capability: 'addPlugin' | 'updatePlugin', value: unknown, args: unknown[]) {
  const plugin = record((value as { plugin?: unknown } | undefined)?.plugin ?? args[0]);
  const name = String(plugin.title || plugin.name || plugin.id || (capability === 'addPlugin' ? args[0] : ''));
  showDesktopToast(
    capability === 'addPlugin' ? t('{{name}} plugin installed.', { name }) : t('{{name}} plugin updated.', { name }),
    'success'
  );
}

export const CapabilitySettings = memo(function CapabilitySettings({
  api,
  category,
  refreshNonce = 0,
  active = true,
  onCompose,
  onOpenCategory,
  onOpenView,
  onOpenUpdate,
  createOpen = false,
  onCreateOpenChange,
}: CapabilitySettingsProps) {
  const initialCache = getCachedCapabilitySettings(api);
  const [data, setData] = useState<Record<string, unknown>>(() => initialCache?.data || {});
  const [hydrating, setHydrating] = useState(() => !initialCache);
  const [pending, setPending] = useState('');
  const [error, setError] = useState(NO_FAILURE);
  const [loadError, setLoadError] = useState(() => initialCache?.error || '');
  const [confirmation, setConfirmation] = useState<SettingsConfirmation | null>(null);
  const activeRef = useRef(active);
  activeRef.current = active;
  const categoryRef = useRef(category);
  categoryRef.current = category;
  const suppressSetupEcho = useRef(false);
  const previousCategoryRef = useRef<CapabilityCategory | null>(null);
  const loadSequence = useRef(0);
  const reading = useRef<Promise<void>>(Promise.resolve());
  // Tail of the in-flight mutation chain: capability calls run one after the
  // other so a burst of clicks lands in order instead of being dropped.
  const mutationChain = useRef<Promise<void>>(Promise.resolve());
  useErrorToast(error.summary, 'settings', error.raw);

  const load = useCallback(
    (force = false): Promise<void> => {
      const read = async () => {
        const sequence = ++loadSequence.current;
        const startedAt = performance.now();
        const cached = getCachedCapabilitySettings(api);
        if (cached) {
          setData(cached.data);
          setLoadError(cached.error);
          setHydrating(false);
        } else {
          setLoadError('');
          setHydrating(true);
        }
        // Cold settings stay behind one spinner until the complete snapshot lands.
        // A warm refresh keeps the cached panel intact and adopts the final sweep
        // in one React commit instead of inserting rows batch by batch.
        const next = await preloadCapabilitySettings(api, force);
        if (sequence !== loadSequence.current) return;
        setData(next.data);
        setLoadError(next.error);
        setHydrating(false);
        // Perf diagnostics (dropped unless MIXDOG_DESKTOP_PERF=1): how long the
        // panel showed skeleton/stale values before real data landed.
        if (!cached) {
          window.mixdogDesktop?.perfLog?.(`settings-hydrate ms=${(performance.now() - startedAt).toFixed(0)}`);
        }
      };
      reading.current = read();
      return reading.current;
    },
    [api]
  );

  const harnessCategory = isHarnessCategory(category);
  const refreshHarness = useCallback(async () => {
    const sections = await refreshCapabilitySections(api, HARNESS_SECTIONS);
    if (Object.keys(sections).length) setData((previous) => applySectionRefresh(previous, sections));
  }, [api]);
  const [harnessReads] = useState(() => createKeyedReadCache<void>());

  // biome-ignore lint/correctness/useExhaustiveDependencies: api and refreshNonce are re-read triggers; load itself only reads api.
  useEffect(() => {
    // Idle warmup mounts hidden panels even with a cold cache. Only an
    // active panel requests data; reopening paints cached data then refreshes.
    if (!active) return;
    void load(true);
    return () => {
      loadSequence.current += 1;
    };
  }, [active, api, load, refreshNonce]);
  useEffect(() => {
    if (!active || (category !== 'plugins' && category !== 'builtins' && category !== 'git')) return;
    const refresh = () => void load(true);
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
    return () => window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
  }, [active, category, load]);
  // A setup-tool change rewrites settings outside this panel: re-read now
  // while visible; a hidden panel refreshes on its next opening.
  useEffect(() => {
    let mounted = true;
    const stop = subscribeSetupChanges(() => {
      if (suppressSetupEcho.current) return;
      invalidateCapabilitySettings(api);
      if (!activeRef.current) return;
      if (isHarnessCategory(categoryRef.current)) void harnessReads.refresh('harness', refreshHarness);
      void outdatedSweepEnded(api).then(() => {
        if (mounted && activeRef.current) void load(true);
      });
    });
    return () => {
      mounted = false;
      stop();
    };
  }, [api, harnessReads, load, refreshHarness]);
  useEffect(() => {
    const previous = previousCategoryRef.current;
    previousCategoryRef.current = category;
    if (!active || !harnessCategory || previous === null || previous === category) return;
    void refreshHarness();
  }, [active, category, harnessCategory, refreshHarness]);
  const { liveSnapshot, updaterState, publishUpdaterState } = useSettingsFeeds(api, active);

  const extensionCategory =
    category === 'plugins' ||
    category === 'skills' ||
    category === 'user-skills' ||
    category === 'mcp' ||
    category === 'connectors';
  const refreshExtensions = useCallback(async () => {
    const sections = await refreshCapabilitySections(api, EXTENSION_SECTIONS);
    if (Object.keys(sections).length) setData((previous) => applySectionRefresh(previous, sections));
  }, [api]);
  // Plugin folders change outside the app: re-read the extension sections the
  // moment the window is back instead of waiting for the next opening.
  useEffect(() => {
    if (!active || !extensionCategory) return;
    const onFocus = () => void refreshExtensions();
    const onVisible = () => {
      if (document.visibilityState === 'visible') void refreshExtensions();
    };
    window.addEventListener('focus', onFocus);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('focus', onFocus);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [active, extensionCategory, refreshExtensions]);

  const run = useCallback(
    async <T,>(
      capability: DesktopCapability,
      args: unknown[] = [],
      key: string = capability,
      refresh = true,
      silent = false,
      errorMode: 'toast' | 'throw' = 'toast'
    ): Promise<T | undefined> => {
      if (!api.invokeCapability || hydrating) return undefined;
      const probe = UNQUEUED_PROBES.has(capability);
      const previous = probe ? undefined : mutationChain.current;
      const task = (async (): Promise<T | undefined> => {
        try {
          await previous;
        } catch {
          /* the prior call reported its own error */
        }
        if (!silent) {
          setPending(key);
          setError(NO_FAILURE);
        }
        try {
          const result = await invokeOrHeld<T>(api, { capability, args });
          if (!result) throw new Error(`${capability} is not available in this window.`);
          invalidateAfterMutation(api, capability);
          if (HARNESS_MUTATIONS.has(capability)) {
            suppressSetupEcho.current = true;
            try {
              announceSetupChange('settings_changed');
            } finally {
              suppressSetupEcho.current = false;
            }
          }
          if (refresh) {
            // Extension and harness lists update from a section read right away;
            // the full sweep below only reconciles the rest.
            if (extensionCategory) await refreshExtensions();
            if (harnessCategory) await refreshHarness();
            if (activeRef.current) void load(true);
          }
          if (capability === 'updatePlugin' || capability === 'addPlugin') {
            showPluginResultToast(capability, result.value, args);
          }
          return result.value;
        } catch (rawReason) {
          const reason = friendlyCapabilityError(rawReason);
          // Throwing callers (the connector dialog) show the error inline; the
          // others already get the generic error toast from `error`.
          if (capability === 'addPlugin' && errorMode === 'throw') {
            showErrorToast(t('Could not install the plugin'), errorMessage(reason));
          }
          if (errorMode === 'throw') throw reason;
          if (!silent) setError(shownFailure(reason));
          return undefined;
        } finally {
          if (!silent) setPending('');
        }
      })();
      if (!probe) {
        mutationChain.current = task.then(
          () => undefined,
          () => undefined
        );
      }
      return task;
    },
    [api, extensionCategory, harnessCategory, hydrating, load, refreshExtensions, refreshHarness]
  );
  const save = useCallback(
    async <T,>(capability: DesktopCapability, args: unknown[]): Promise<T | undefined> => {
      const saved = await run<T>(capability, args);
      if (saved !== undefined) await reading.current;
      return saved;
    },
    [run]
  );

  /** Runs a host call under a pending key and shows its failure. */
  const perform = useCallback(async (key: string, action: () => Promise<void>) => {
    setPending(key);
    setError(NO_FAILURE);
    try {
      await action();
    } catch (reason) {
      setError(shownFailure(reason));
    } finally {
      setPending('');
    }
  }, []);

  const checkDesktopUpdate = useCallback(async (): Promise<void> => {
    const check = api.checkForDesktopUpdate;
    if (!check || pending || hydrating) return;
    await perform('desktop-update', async () => publishUpdaterState(await check.call(api)));
  }, [api, hydrating, pending, perform, publishUpdaterState]);

  const installDesktopUpdate = useCallback(
    async (confirmed?: boolean): Promise<void> => {
      const install = api.showDesktopUpdate;
      if (!install || updaterState.status !== 'ready' || pending || hydrating) return;
      await perform('desktop-update', async () => publishUpdaterState(await install.call(api, confirmed === true)));
    },
    [api, hydrating, pending, perform, publishUpdaterState, updaterState.status]
  );

  const confirm = useCallback((options: SettingsConfirmation) => setConfirmation(options), []);
  const pushNotice = useCallback((message: string, tone: 'info' | 'warn' = 'info') => {
    showDesktopToast(message, tone);
  }, []);

  const effectivePending = hydrating ? 'settings-hydrating' : pending;
  const closeCreate = useCallback(() => onCreateOpenChange?.(false), [onCreateOpenChange]);
  const context = useMemo<PanelContext>(
    () => ({
      api,
      data,
      snapshot: liveSnapshot,
      pending: effectivePending,
      run,
      save,
      refreshExtensions,
      refreshHarness,
      confirm,
      notice: pushNotice,
      updaterState,
      checkDesktopUpdate,
      installDesktopUpdate,
      compose: onCompose,
      openCategory: onOpenCategory,
      openView: onOpenView,
      openUpdate: onOpenUpdate,
      createOpen,
      closeCreate,
      active,
    }),
    [
      active,
      api,
      checkDesktopUpdate,
      closeCreate,
      confirm,
      createOpen,
      data,
      effectivePending,
      installDesktopUpdate,
      liveSnapshot,
      onCompose,
      onOpenCategory,
      onOpenUpdate,
      onOpenView,
      pushNotice,
      refreshExtensions,
      refreshHarness,
      run,
      save,
      updaterState,
    ]
  );

  return (
    <PaneSurfaceGate ready label={t('Loading settings…')}>
      <div className="capability-settings-content">
        {loadError && (
          <ErrorNotice
            failed={t("Couldn't load some settings.")}
            error={loadError}
            role="status"
            onRetry={() => void load(true)}
          />
        )}
        <CategoryPanel category={category} context={context} />
        {confirmation && <SettingsConfirmDialog options={confirmation} onClose={() => setConfirmation(null)} />}
      </div>
    </PaneSurfaceGate>
  );
});
