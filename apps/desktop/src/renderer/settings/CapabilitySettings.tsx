import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

import type {
  DesktopCapability,
  DesktopModelOption,
  DesktopUpdaterState,
  SessionSnapshot,
} from '../../shared/contract';

import { PaneSurfaceGate } from '../PaneSurfaceGate';
import { effortAutoField, readEffortAuto, routeAutoEffortCapable } from '../auto-effort-store';
import { showDesktopToast, showErrorToast, useErrorToast } from '../notifications';
import { ErrorNotice, errorMessageText, errorSummary } from '../ErrorNotice';
import { t } from '../i18n';
import { record } from '../record-utils';
import { REMOTE_CONNECTION_READY_EVENT } from '../remote-connection-state';
import { draftModelSelectionFromSnapshot } from '../draft-pane-prefs-store';
import { acknowledgeLeadRoute, invalidateSidebarReferenceForMutation } from '../sidebar-reference-cache';
import { invalidateSkillCatalogForMutation } from '../composer-skill-mentions';
import { announceSetupChange, subscribeSetupChanges } from '../setup-change-refresh';
import { SettingsConfirmDialog } from './capability-controls';
import {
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
} from './capability-data';
import { CategoryPanel } from './capability-panels';
import { friendlyCapabilityError } from './remote-capability-guard';
import { isHarnessCategory } from './settings-items';
import { errorMessage } from '../editor-pane-session-errors';
import { invokeOrHeld } from '../section-capabilities';
import { isSshConnectionWindow } from '../desktop-connection';
export { getCachedCapabilitySettings, preloadCapabilitySettings } from './capability-data';
export { OAuthControl } from './capability-panels';

// The updater is this PC's: a server window neither reads nor checks it.
const serverWindow = isSshConnectionWindow();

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
  'saveProjectInstruction',
  'deleteProjectInstruction',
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

/** The route for a picked model: the active route's explicit effort/fast/auto-effort when it is that model, else only the model's saved explicit choices. */
function modelRouteRequest(model: DesktopModelOption, active: Record<string, unknown>) {
  const isActiveRoute = active.provider === model.provider && active.model === model.model;
  const explicitEffort = isActiveRoute ? String(active.effort || '') : model.savedEffort || '';
  const effort =
    explicitEffort && model.effortOptions.some((entry) => entry.value === explicitEffort) ? explicitEffort : undefined;
  let fast: boolean | undefined;
  if (model.fastCapable) {
    if (isActiveRoute && typeof active.fast === 'boolean') fast = active.fast;
    else if (typeof model.savedFast === 'boolean') fast = model.savedFast;
    else fast = model.fastPreferred;
  }
  const effortAuto = routeAutoEffortCapable(model)
    ? readEffortAuto(isActiveRoute ? active.effortAuto : model.savedEffortAuto)
    : undefined;
  return {
    provider: model.provider,
    model: model.model,
    ...(effort ? { effort } : {}),
    ...(fast === undefined ? {} : { fast }),
    ...effortAutoField(effortAuto, true),
  };
}

export const CapabilitySettings = memo(function CapabilitySettings({
  api,
  category,
  sessionId,
  refreshNonce = 0,
  active = true,
  onCompose,
  onOpenCategory,
  createOpen = false,
  onCreateOpenChange,
  portalConfirm = false,
}: CapabilitySettingsProps) {
  const initialCache = getCachedCapabilitySettings(api);
  const [data, setData] = useState<Record<string, unknown>>(() => initialCache?.data || {});
  const [hydrating, setHydrating] = useState(() => !initialCache);
  const [pending, setPending] = useState('');
  const [error, setError] = useState(NO_FAILURE);
  const [loadError, setLoadError] = useState(() => initialCache?.error || '');
  const [confirmation, setConfirmation] = useState<SettingsConfirmation | null>(null);
  const [liveSnapshot, setLiveSnapshot] = useState<SessionSnapshot>(null);
  const [updaterState, setUpdaterState] = useState<DesktopUpdaterState>({ status: 'disabled' });
  const [hasOpened, setHasOpened] = useState(active);
  if (active && !hasOpened) setHasOpened(true);
  const activeRef = useRef(active);
  activeRef.current = active;
  const categoryRef = useRef(category);
  categoryRef.current = category;
  const suppressSetupEcho = useRef(false);
  const previousCategoryRef = useRef<CapabilityCategory | null>(null);
  const latestSnapshot = useRef(liveSnapshot);
  const latestUpdaterState = useRef(updaterState);
  useLayoutEffect(() => {
    if (!active) return;
    setLiveSnapshot(latestSnapshot.current);
    setUpdaterState(latestUpdaterState.current);
  }, [active]);
  const [revision, setRevision] = useState(0);
  const loadSequence = useRef(0);
  // Tail of the in-flight mutation chain: capability calls run one after the
  // other so a burst of clicks lands in order instead of being dropped.
  const mutationChain = useRef<Promise<void>>(Promise.resolve());
  useErrorToast(error.summary, 'settings', error.raw);

  const load = useCallback(
    async (force = false) => {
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
    },
    [api]
  );

  const harnessCategory = isHarnessCategory(category);
  const refreshHarness = useCallback(async () => {
    const sections = await refreshCapabilitySections(api, HARNESS_SECTIONS);
    if (Object.keys(sections).length) setData((previous) => applySectionRefresh(previous, sections));
  }, [api]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api, refreshNonce and revision are re-read triggers; load itself only reads api.
  useEffect(() => {
    // Idle warmup mounts hidden panels even with a cold cache. Only an
    // active panel requests data; reopening paints cached data then refreshes.
    if (!active) return;
    void load(true);
    return () => {
      loadSequence.current += 1;
    };
  }, [active, api, load, refreshNonce, revision]);
  useEffect(() => {
    if (!active || (category !== 'plugins' && category !== 'builtins' && category !== 'git')) return;
    const refresh = () => void load(true);
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
    return () => window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
  }, [active, category, load]);
  // A setup-tool change rewrites settings outside this panel: re-read now
  // while visible; a hidden panel refreshes on its next opening.
  useEffect(
    () =>
      subscribeSetupChanges(() => {
        if (suppressSetupEcho.current) return;
        invalidateCapabilitySettings(api);
        if (activeRef.current && isHarnessCategory(categoryRef.current)) void refreshHarness();
        setRevision((value) => value + 1);
      }),
    [api, refreshHarness]
  );
  useEffect(() => {
    const previous = previousCategoryRef.current;
    previousCategoryRef.current = category;
    if (!active || !harnessCategory || previous === null || previous === category) return;
    void refreshHarness();
  }, [active, category, harnessCategory, refreshHarness]);
  useEffect(() => {
    if (!hasOpened) return;
    let live = true;
    const receive = (snapshot: SessionSnapshot) => {
      if (!live) return;
      latestSnapshot.current = snapshot;
      if (activeRef.current) setLiveSnapshot(snapshot);
    };
    void api
      .getSnapshot?.()
      .then(receive)
      .catch(() => {});
    // Keep receiving while hidden, but publish to React only while visible.
    // The layout effect above adopts the latest value before reopening paints.
    const unsubscribe = api.subscribeState?.(receive);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [api, hasOpened]);
  useEffect(() => {
    if (!hasOpened || serverWindow) return;
    let live = true;
    const receive = (next: DesktopUpdaterState) => {
      if (!live) return;
      latestUpdaterState.current = next;
      if (activeRef.current) setUpdaterState(next);
    };
    void api
      .getUpdaterState?.()
      .then(receive)
      .catch(() => {});
    const unsubscribe = api.subscribeUpdaterState?.(receive);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [api, hasOpened]);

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
          const result = (await invokeOrHeld<T>(api, { capability, args }))!;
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
            setRevision((value) => value + 1);
          }
          if (capability === 'updatePlugin' || capability === 'addPlugin') {
            const plugin = record((result.value as { plugin?: unknown } | undefined)?.plugin ?? args[0]);
            const name = String(
              plugin.title || plugin.name || plugin.id || (capability === 'addPlugin' ? args[0] : '')
            );
            showDesktopToast(
              capability === 'addPlugin'
                ? t('{{name}} plugin installed.', { name })
                : t('{{name}} plugin updated.', { name }),
              'success'
            );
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
    [api, extensionCategory, harnessCategory, hydrating, refreshExtensions, refreshHarness]
  );

  const checkDesktopUpdate = useCallback(async (): Promise<void> => {
    if (!api.checkForDesktopUpdate || pending || hydrating) return;
    setPending('desktop-update');
    setError(NO_FAILURE);
    try {
      const next = await api.checkForDesktopUpdate();
      latestUpdaterState.current = next;
      if (activeRef.current) setUpdaterState(next);
    } catch (reason) {
      setError(shownFailure(reason));
    } finally {
      setPending('');
    }
  }, [api, hydrating, pending]);

  const installDesktopUpdate = useCallback(
    async (confirmed?: boolean): Promise<void> => {
      if (!api.showDesktopUpdate || updaterState.status !== 'ready' || pending || hydrating) return;
      setPending('desktop-update');
      setError(NO_FAILURE);
      try {
        const next = await api.showDesktopUpdate(confirmed === true);
        latestUpdaterState.current = next;
        if (activeRef.current) setUpdaterState(next);
      } catch (reason) {
        setError(shownFailure(reason));
      } finally {
        setPending('');
      }
    },
    [api, hydrating, pending, updaterState.status]
  );

  const route = useCallback(
    async (model: DesktopModelOption) => {
      if (!api.setModelRoute || pending || hydrating) return;
      setPending('model-route');
      setError(NO_FAILURE);
      try {
        const snapshot = await api.setModelRoute(modelRouteRequest(model, record(liveSnapshot)));
        // As Workflows does: no older preset read may replace the answered Lead.
        acknowledgeLeadRoute(api, { ...draftModelSelectionFromSnapshot(snapshot) });
        announceSetupChange('set_route');
        invalidateCapabilitySettings(api);
        setRevision((value) => value + 1);
      } catch (reason) {
        setError(shownFailure(reason));
      } finally {
        setPending('');
      }
    },
    [api, hydrating, liveSnapshot, pending]
  );

  const setFast = useCallback(
    async (enabled: boolean) => {
      if (!api.setFast || pending || hydrating) return;
      setPending('fast');
      setError(NO_FAILURE);
      try {
        await api.setFast(enabled);
        invalidateCapabilitySettings(api);
        setRevision((value) => value + 1);
      } catch (reason) {
        setError(shownFailure(reason));
      } finally {
        setPending('');
      }
    },
    [api, hydrating, pending]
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
      sessionId,
      pending: effectivePending,
      run,
      refreshExtensions,
      refreshHarness,
      route,
      setFast,
      confirm,
      notice: pushNotice,
      updaterState,
      checkDesktopUpdate,
      installDesktopUpdate,
      compose: onCompose,
      openCategory: onOpenCategory,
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
      pushNotice,
      refreshExtensions,
      refreshHarness,
      route,
      run,
      sessionId,
      setFast,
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
        {confirmation && (
          <SettingsConfirmDialog options={confirmation} portal={portalConfirm} onClose={() => setConfirmation(null)} />
        )}
      </div>
    </PaneSurfaceGate>
  );
});
