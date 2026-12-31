import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { routeCatalogRow, routeEffortState } from './route-effort';
import type {
  DesktopModelOption,
  DesktopModelSelection,
  DesktopOrchestrationMode,
  DesktopStreamPosition,
  SessionSnapshot,
} from '../shared/contract';
import { beginBootSurface, holdBootSurface, reportBootSurfaceReady, reportBootSurfaceStage } from './boot-metrics';
import { routePreferenceStore } from './app-route-preference';
import { streamMarkAfterCall, useModelSelection } from './use-model-selection';
import { publishInheritedOrchestrationMode, useInheritedOrchestrationMode } from './orchestration-mode-store';
import type { RecordValue } from './desktop-types';
import { t } from './i18n';
import {
  cachedModelRow,
  invalidateSharedModelCatalogRequest,
  releaseSettledModelCatalogRequest,
  routePickerModel,
} from './model-catalog-cache';
import { agentProvider, useAgentRoute } from './acp-agent-status';
import { useProviderModelCatalog } from './use-model-catalog';
import { catalogProviderNames, customProviderDisplayNames, filterConfiguredModels } from './model-catalog';
import {
  effortForModelChoice,
  modelOffersUltrafast,
  preferredModelEffort,
  preferredModelParameters,
  type RouteSpeed,
  speedRouteFields,
} from './model-route-utils';
import { RouteEditor } from './RouteEditor';
import type { RouteSessionChoice } from './route-editor-panes';
import { contextTokensChange, routedExactContextTokens } from './route-editor-context';
import {
  effortAutoField,
  hostRouteAutoEffort,
  pickEffortAuto,
  readEffortAuto,
  routeAutoEffortCapable,
  useAutoEffortRoute,
} from './auto-effort-store';
import { OpenSelect } from './OpenSelect';
import { InitialSurface } from './InitialSurface';
import { modelContextWindow, modelDisplayName, modelFastAvailable, modelMaxContextWindow } from './provider-display';
import { shouldShowFastControl } from './renderer-logic.mjs';
import type { SettingsSection } from './slash-commands';
import {
  freshWorkflowOptions,
  seededWorkflowOptions,
  storeWorkflowOptions,
  subscribeWorkflowOptions,
  workflowOptions,
  type WorkflowOption,
} from './workflow-options-cache';

import {
  applyModelPreferenceToModels,
  applyModelPreferenceToSetup,
  listedModels,
  orderModelsByRecency,
  requestModelManagementProvider,
  type ModelPreferenceChange,
} from './model-visibility';
import { invalidateCapabilitySettings } from './settings/capability-data';
import {
  invalidateSidebarReferenceForMutation,
  loadSidebarReferences,
  readSidebarReference,
} from './sidebar-reference-cache';

// Model-style trigger for changing the active session workflow. With a
// `sessionId` (an existing session's composer) the pick switches that session
// alone (from its next turn while one runs); the configured default for new
// sessions stays.
export const WorkflowSelect = memo(function WorkflowSelect({
  workflow,
  disabled,
  invokeResult,
  applySnapshot,
  onDraftChange,
  sessionId,
}: {
  workflow?: RecordValue | null;
  disabled: boolean;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  onDraftChange?: (workflow: { id: string; name: string }) => void;
  sessionId?: string;
}) {
  const { options, optionsSettled } = useWorkflowOptions();
  const [switching, setSwitching] = useState(false);
  const switchGuard = useRef(false);
  beginBootSurface('workflow-controls', 'catalog');
  // The seeded list already answers whether this control belongs in the row, so
  // a workspace that has loaded one before is ready on its first frame.
  const workflowReady = optionsSettled || options.length > 0;
  useEffect(() => {
    reportBootSurfaceStage('workflow-controls', 'catalog', 'module');
    if (!workflowReady) return;
    reportBootSurfaceReady('workflow-controls', 'catalog', 'shell');
  }, [workflowReady]);
  useEffect(() => {
    if (!optionsSettled) return;
    reportBootSurfaceStage('workflow-controls', 'catalog', 'data');
  }, [optionsSettled]);
  const inherited = options.find((option) => option.active) || options[0];
  const selectedId = String(workflow?.id || inherited?.value || '');
  const selected = options.find((option) => option.value === selectedId);
  const changeWorkflow = async (id: string) => {
    if (disabled || switchGuard.current || !id || id === selectedId) return;
    if (onDraftChange) {
      onDraftChange({
        id,
        name: options.find((option) => option.value === id)?.label || id,
      });
      return;
    }
    switchGuard.current = true;
    setSwitching(true);
    try {
      const result = await invokeResult(() =>
        window.mixdogDesktop.invokeCapability<string>(
          sessionId
            ? { capability: 'setWorkflow', args: [id, { scope: 'session' }], sessionId }
            : { capability: 'setWorkflow', args: [id] }
        )
      );
      if (result !== undefined) applySnapshot(result.snapshot);
    } finally {
      switchGuard.current = false;
      setSwitching(false);
    }
  };
  // A workspace with one pack has nothing to choose, so the control leaves the
  // context row entirely instead of opening a menu with a single row. It never
  // reserves a slot either: appearing and then vanishing would shift the row.
  if (options.length < 2) return null;
  return (
    <div className="composer-route-workflow">
      <OpenSelect
        variant="route"
        className="workflow-context-select"
        ariaLabel={t('Workflow')}
        tooltip={t('Select workflow')}
        disabled={disabled || switching || !optionsSettled}
        value={selectedId}
        displayValue={String(workflow?.name || selected?.label || selectedId)}
        onChange={(value) => void changeWorkflow(value)}
        options={options}
      />
    </div>
  );
});

/** The workflow catalog every workflow picker shares (workflow-options-cache). */
function useWorkflowOptions() {
  const [options, setOptions] = useState<WorkflowOption[]>(seededWorkflowOptions);
  const [optionsSettled, setOptionsSettled] = useState(() => freshWorkflowOptions() !== null);
  const [reloadNonce, setReloadNonce] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: reloadNonce is a deliberate trigger that forces the workflow list to reload.
  useEffect(() => {
    const shared = freshWorkflowOptions();
    if (shared) {
      setOptions(shared);
      setOptionsSettled(true);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        // The host-scoped shared loader: concurrent pickers share one read.
        await loadSidebarReferences(window.mixdogDesktop, ['workflows']);
        const loaded = workflowOptions(readSidebarReference('workflows'));
        if (!cancelled && loaded.length) {
          storeWorkflowOptions(loaded);
          setOptions(loaded);
        }
      } catch {
        // Optional chrome settles to the configured engine default.
      } finally {
        if (!cancelled) setOptionsSettled(true);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [reloadNonce]);
  useEffect(() => {
    const reload = () => setReloadNonce((nonce) => nonce + 1);
    const retry = () => {
      if (freshWorkflowOptions()?.length) return;
      reload();
    };
    const unsubscribe = subscribeWorkflowOptions(reload);
    window.addEventListener('mixdog:remote-state-gap', retry);
    window.addEventListener('mixdog:remote-reconnected', retry);
    return () => {
      unsubscribe();
      window.removeEventListener('mixdog:remote-state-gap', retry);
      window.removeEventListener('mixdog:remote-reconnected', retry);
    };
  }, []);
  return { options, optionsSettled };
}

/** The delegation choices, labelled as the New Task chip lists them. */
function orchestrationModeOptions(): Array<{ value: DesktopOrchestrationMode; label: string; description: string }> {
  return [
    { value: 'none', label: t('Solo'), description: t('No delegation') },
    { value: 'focused', label: t('Assisted'), description: t('Supporting delegation') },
    { value: 'balanced', label: t('Collaborative'), description: t('Balanced delegation') },
    { value: 'swarm', label: t('Swarm'), description: t('Maximum delegation') },
  ];
}

/**
 * A conversation's workflow and delegation mode as rows of its route menu.
 * A pick switches that session alone — at once between turns, from the next
 * response while one runs (`pending` until it applies, never refused); the
 * configured defaults for new tasks stay. The workflow row is left out while
 * only one workflow exists.
 */
export function useSessionRouteChoices({
  sessionId,
  workflow,
  mode,
  pendingWorkflow = false,
  pendingMode = false,
  disabled,
  invokeResult,
  applySnapshot,
}: {
  sessionId: string;
  workflow?: RecordValue | null;
  mode?: DesktopOrchestrationMode | null;
  pendingWorkflow?: boolean;
  pendingMode?: boolean;
  disabled: boolean;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
}): RouteSessionChoice[] {
  const { options } = useWorkflowOptions();
  // The same rows while what they show is the same: every snapshot of a running turn reaches here, and a new list
  // would draw the composer and the session panel again.
  const workflowId = String(workflow?.id || '');
  const workflowName = String(workflow?.name || '');
  return useMemo(() => {
    if (!sessionId) return [];
    const send = (capability: 'setWorkflow' | 'setOrchestrationMode', value: string) =>
      void invokeResult(() =>
        window.mixdogDesktop.invokeCapability({ capability, args: [value, { scope: 'session' }], sessionId })
      ).then((result) => {
        if (result !== undefined) applySnapshot(result.snapshot);
      });
    const choices: RouteSessionChoice[] = [];
    if (options.length >= 2) {
      const selected = workflowId || String(options.find((option) => option.active)?.value || '');
      choices.push(
        workflowChoice(options, selected, workflowName ? { name: workflowName } : null, {
          pending: pendingWorkflow,
          disabled,
          onSelect: (value) => send('setWorkflow', value),
        })
      );
    }
    if (mode) {
      choices.push(
        orchestrationModeChoice(mode, {
          pending: pendingMode,
          disabled,
          onSelect: (value) => send('setOrchestrationMode', value),
        })
      );
    }
    return choices;
  }, [
    options,
    sessionId,
    workflowId,
    workflowName,
    mode,
    pendingWorkflow,
    pendingMode,
    disabled,
    invokeResult,
    applySnapshot,
  ]);
}

type ChoiceAction = Pick<RouteSessionChoice, 'pending' | 'disabled' | 'onSelect'>;

function workflowChoice(
  options: WorkflowOption[],
  workflowId: string,
  workflow: RecordValue | null | undefined,
  action: ChoiceAction
): RouteSessionChoice {
  return {
    id: 'workflow',
    label: t('Workflow'),
    value: workflowId,
    valueLabel: String(workflow?.name || options.find((option) => option.value === workflowId)?.label || workflowId),
    options: options.map((option) => ({ value: option.value, label: option.label })),
    ...action,
  };
}

function orchestrationModeChoice(mode: DesktopOrchestrationMode, action: ChoiceAction): RouteSessionChoice {
  const modes = orchestrationModeOptions();
  return {
    id: 'orchestration-mode',
    label: t('Delegation mode'),
    value: mode,
    valueLabel: modes.find((option) => option.value === mode)?.label || mode,
    options: modes,
    ...action,
  };
}

/** A New Task draft's workflow and delegation mode as rows, as its context
 *  bar's WorkflowSelect and OrchestrationModeSelect offer them: a pick stages
 *  the draft's own. A row is left out without its handler, the workflow row
 *  also while only one workflow exists. */
export function useDraftRouteChoices({
  workflow,
  mode,
  disabled,
  onWorkflow,
  onMode,
}: {
  workflow: RecordValue | null;
  mode: DesktopOrchestrationMode | null;
  disabled: boolean;
  onWorkflow?: (workflow: { id: string; name: string }) => void;
  onMode?: (mode: DesktopOrchestrationMode) => void;
}): RouteSessionChoice[] {
  const { options, optionsSettled } = useWorkflowOptions();
  const inherited = useInheritedOrchestrationMode(!mode);
  const choices: RouteSessionChoice[] = [];
  if (onWorkflow && options.length >= 2) {
    const workflowId = String(workflow?.id || (options.find((option) => option.active) || options[0])?.value || '');
    choices.push(
      workflowChoice(options, workflowId, workflow, {
        disabled: disabled || !optionsSettled,
        onSelect: (id) => {
          if (id !== workflowId) onWorkflow({ id, name: options.find((option) => option.value === id)?.label || id });
        },
      })
    );
  }
  const selected = mode ?? inherited;
  if (onMode && selected) {
    choices.push(
      orchestrationModeChoice(selected, {
        disabled,
        onSelect: (value) => {
          if (value !== selected) onMode(value as DesktopOrchestrationMode);
        },
      })
    );
  }
  return choices;
}

export const OrchestrationModeSelect = memo(function OrchestrationModeSelect({
  mode,
  disabled,
  invokeResult,
  applySnapshot,
  onDraftChange,
}: {
  mode?: DesktopOrchestrationMode | null;
  disabled: boolean;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  onDraftChange?: (mode: DesktopOrchestrationMode) => void;
}) {
  const inherited = useInheritedOrchestrationMode(!mode);
  const [switching, setSwitching] = useState(false);
  const guard = useRef(false);
  const selected = mode ?? inherited;
  const change = async (value: string) => {
    if (disabled || guard.current || value === selected) return;
    const next = value as DesktopOrchestrationMode;
    if (onDraftChange) {
      onDraftChange(next);
      return;
    }
    guard.current = true;
    setSwitching(true);
    try {
      const result = await invokeResult(() =>
        window.mixdogDesktop.invokeCapability({
          capability: 'setOrchestrationMode',
          args: [next],
        })
      );
      if (result !== undefined) {
        publishInheritedOrchestrationMode(next);
        applySnapshot(result.snapshot);
      }
    } finally {
      guard.current = false;
      setSwitching(false);
    }
  };
  return (
    <div className="composer-route-workflow">
      {selected ? (
        <OpenSelect
          variant="route"
          className="context-pill-select orchestration-mode-select"
          ariaLabel={t('Orchestration Mode')}
          tooltip={t('Delegation mode')}
          disabled={disabled || switching}
          value={selected}
          onChange={(value) => void change(value)}
          options={orchestrationModeOptions()}
        />
      ) : (
        <InitialSurface variant="control" />
      )}
    </div>
  );
});

/** The context slider owns the window whenever it is available, so a
 *  provider's own context-window parameter (Cursor 272K/1M) never travels with
 *  a route: Cursor derives its variant from selectedContextWindow, and a stale
 *  272k parameter alongside a raised window has no valid max-mode variant. */
function routeModelParameters(parameters: Record<string, string>, maxContextWindow: number): Record<string, string> {
  if (!(maxContextWindow > 0)) return parameters;
  return Object.fromEntries(Object.entries(parameters).filter(([id]) => id !== 'context'));
}

/** The model's default window as a slider stop: a multiple of 10 within
 *  10–100, or 100 when the model has no adjustable window. */
export function defaultContextPercent(defaultWindow: number, maxWindow: number): number {
  if (!(maxWindow > 0)) return 100;
  return Math.max(10, Math.min(100, Math.round((defaultWindow / maxWindow) * 10) * 10));
}

/** A requested Context percent as a slider stop: a multiple of 10 within 10–100. */
export function contextSliderPercent(requested: number): number {
  return Math.max(10, Math.min(100, Math.round(requested / 10) * 10));
}

/** Tokens a slider stop routes; the default stop keeps the model's own default window. */
export function contextTokensForPercent(
  percent: number,
  contextWindow: { defaultPercent: number; defaultTokens: number; maxTokens: number }
): number {
  return percent === contextWindow.defaultPercent
    ? contextWindow.defaultTokens
    : Math.floor((contextWindow.maxTokens * percent) / 100);
}

export function modelChoiceSelection(
  option: DesktopModelOption,
  current: {
    provider: string;
    model: string;
    effort: string;
    fast: boolean;
    effortAuto?: boolean | undefined;
    modelParameters: Record<string, string>;
    contextPercent?: number;
    exactContextField: { contextTokens?: number };
  }
): DesktopModelSelection {
  const { effort, effortAuto, exactContextField } = current;
  const values = option.effortOptions.map((entry) => entry.value);
  const sameModel = option.provider === current.provider && option.model === current.model;
  const remembered = routePreferenceStore.get(option.provider, option.model);
  const nextEffort = effortForModelChoice({
    values,
    sameModel,
    current: effort,
    saved: option.savedEffort,
    remembered: remembered?.effort,
  });
  const effectiveNextEffort = nextEffort ?? preferredModelEffort(option);
  let requestedFast: boolean | undefined;
  if (option.fastCapable) {
    if (sameModel) requestedFast = current.fast;
    else if (typeof remembered?.fast === 'boolean') requestedFast = remembered.fast;
    else if (typeof option.savedFast === 'boolean') requestedFast = option.savedFast;
    else requestedFast = option.fastPreferred;
  }
  const nextEffortAuto = routeAutoEffortCapable(option)
    ? sameModel
      ? readEffortAuto(effortAuto)
      : pickEffortAuto(remembered?.effortAuto, option.savedEffortAuto)
    : undefined;
  const nextModelParameters = preferredModelParameters(
    option,
    sameModel ? current.modelParameters : remembered?.modelParameters || {}
  );
  const optionMaxWindow = modelMaxContextWindow(option);
  const optionDefaultWindow = modelContextWindow(option);
  const optionDefaultPercent = defaultContextPercent(optionDefaultWindow, optionMaxWindow);
  // The last route remembered for this model wins, its exact window included; with none, the saved setting.
  const rememberedPercent = Number(remembered?.contextPercent);
  const rememberedTokens = routedExactContextTokens(remembered?.contextTokens, optionDefaultWindow, optionMaxWindow);
  const restoredTokens =
    rememberedPercent || rememberedTokens
      ? rememberedTokens
      : routedExactContextTokens(option.savedContextTokens, optionDefaultWindow, optionMaxWindow);
  const restoredExact =
    !sameModel && restoredTokens
      ? contextTokensChange(restoredTokens, {
          defaultPercent: optionDefaultPercent,
          defaultTokens: optionDefaultWindow,
          maxTokens: optionMaxWindow,
        })
      : null;
  const nextContextPercent = sameModel
    ? current.contextPercent
    : rememberedPercent || restoredExact?.percent || Number(option.savedContextPercent) || optionDefaultPercent;
  const nextFast =
    requestedFast === undefined
      ? undefined
      : modelFastAvailable(option, effectiveNextEffort, nextModelParameters) && requestedFast;
  return {
    provider: option.provider,
    model: option.model,
    ...(nextEffort ? { effort: nextEffort } : {}),
    ...(nextFast === undefined ? {} : { fast: nextFast }),
    ...effortAutoField(nextEffortAuto, true),
    ...(option.modelParameterOptions?.length
      ? { modelParameters: routeModelParameters(nextModelParameters, optionMaxWindow) }
      : {}),
    ...(optionMaxWindow > 0 && nextContextPercent ? { contextPercent: nextContextPercent } : {}),
    ...(optionMaxWindow > 0 && sameModel ? exactContextField : {}),
    ...(optionMaxWindow > 0 && restoredExact?.tokens ? { contextTokens: restoredExact.tokens } : {}),
  };
}

const NOTHING_LEFT_OUT: ReadonlySet<string> = new Set();

export const ModelSelector = memo(function ModelSelector({
  provider: sourceProvider,
  model: sourceModel,
  effort: sourceEffort,
  fast: sourceFast,
  fastCapable: sourceFastCapable,
  effortAuto: sourceEffortAuto,
  turnEffort = '',
  modelParameters: sourceModelParameters,
  contextPercent: sourceContextPercent,
  contextTokens: sourceContextTokens,
  modelDisabled,
  tuningDisabled,
  invokeResult,
  onOpenSettings,
  onDraftModelSelection,
  onRoutePreferenceApplied,
  sessionId,
  answersModelPickerRequests = false,
  sheetAlign,
  sheetPlacement,
  sessionChoices,
  triggerRowLabel,
}: {
  /** A conversation's workflow / delegation rows (useSessionRouteChoices). */
  sessionChoices?: RouteSessionChoice[];
  /** The side the sheet opens toward (RouteEditor `placement`). */
  sheetPlacement?: 'above' | 'below';
  /** The trigger is the session panel's row of this name. */
  triggerRowLabel?: string;
  /** True only for the focused, visible conversation pane. */
  answersModelPickerRequests?: boolean;
  /** The pill edge its sheet lines up with (RouteEditor `align`). */
  sheetAlign?: 'start' | 'end';
  provider: string;
  model: string;
  effort: string;
  fast: boolean;
  fastCapable: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  /** The effort Auto resolved for the active/last turn on this route. */
  turnEffort?: string;
  modelParameters?: Record<string, string>;
  contextPercent?: number;
  /** Exact context window; overrides contextPercent. */
  contextTokens?: number;
  modelDisabled: boolean;
  tuningDisabled: boolean;
  /** The pane's session. Route changes address it directly, so a background
   *  pane can change ITS model without the window's focus deciding. */
  sessionId?: string;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  onOpenSettings: (section?: SettingsSection | null) => void;
  onDraftModelSelection?: (selection: DesktopModelSelection) => void;
  onRoutePreferenceApplied?: (selection: DesktopModelSelection, options?: { modelChoice?: boolean }) => void;
}) {
  const { selection, begin, settle } = useModelSelection(sessionId || '', {
    provider: sourceProvider,
    model: sourceModel,
    effort: sourceEffort,
    fast: sourceFast,
    ...effortAutoField(sourceEffortAuto, true),
    modelParameters: sourceModelParameters,
    contextPercent: sourceContextPercent,
    ...(sourceContextTokens ? { contextTokens: sourceContextTokens } : {}),
  });
  const {
    provider,
    model,
    effort = '',
    fast = false,
    effortAuto,
    modelParameters,
    contextPercent,
    contextTokens: selectedContextTokens,
  } = selection;
  // The trigger and its tuning draw from the route's own cached row; the whole catalog is read only for a route that
  // row cannot name, or when the picker opens (onOpenModelPane).
  const {
    models,
    setModels,
    providerSetup,
    setProviderSetup,
    catalogError,
    providerSetupError,
    catalogLoaded,
    startupCatalogSettled,
    liveCatalogSettled,
    catalogRefreshing,
    nothingToRunOn,
    loadCatalog,
  } = useProviderModelCatalog({ load: !cachedModelRow(provider, model) });
  // Every route write carries the route's explicit Auto flag, like `fast`.
  // An older host rejects the field, so it travels only to a host that takes it.
  const carriedEffortAutoField = effortAutoField(effortAuto, hostRouteAutoEffort());
  // Newest request wins. An older reply may land after a newer choice, so only
  // the current token may publish its snapshot; useModelSelection already
  // ignores a stale settle.
  const latestRouteToken = useRef(0);
  const modelBootKey = `${provider || 'none'}:${model || 'none'}`;
  beginBootSurface('model-controls', modelBootKey);
  // A restored session renders its controls before its route is known
  // (`none:none`), then re-keys on the route: the superseded key must not
  // hold the boot cover waiting for a ready no render will report.
  useEffect(() => holdBootSurface('model-controls', modelBootKey), [modelBootKey]);
  // The whole catalog, newest first per provider. Which rows /model lists is
  // Model management's call (selectableModels); a hidden model in use still
  // names the trigger from here.
  const catalogModels = useMemo(() => orderModelsByRecency(models), [models]);
  // The catalog starts empty on a cold start, so a perfectly valid route — a
  // schedule/webhook session opened right after it ran — could not be named
  // from it. The RAW catalog answers those cases.
  const routeEffortInput = {
    provider,
    model,
    effort,
    effortAuto,
    draft: Boolean(onDraftModelSelection),
    preview: provider !== sourceProvider || model !== sourceModel,
  };
  const { known, agentTier } = routeCatalogRow(models, provider, model);
  // Native Antigravity pins a suffixed id on the wire, so an effort choice must address the base model.
  const pickerModel = routePickerModel(model, agentTier);
  // A route on an external agent is the agent's whatever the catalog holds now; the controls it has no use for
  // are left out, not disabled.
  const agentRoute = useAgentRoute(provider, model, known);
  const awaitingRoute = !known && !agentRoute && !startupCatalogSettled;
  // A route added since the cache was written is not "Select model" until the live catalog has said so.
  const loadingRoute = awaitingRoute || (Boolean(model) && !known && !agentRoute && !liveCatalogSettled);
  const notApplicable = agentRoute?.notApplicable ?? NOTHING_LEFT_OUT;
  const autoEffortRoute = useAutoEffortRoute(
    known?.autoEffortCapable === true && !notApplicable.has('autoEffort'),
    effortAuto,
    (enabled) => changeAutoEffort(enabled),
    known !== undefined
  );
  useEffect(() => {
    reportBootSurfaceStage('model-controls', modelBootKey, 'module');
    if (!awaitingRoute) reportBootSurfaceReady('model-controls', modelBootKey, 'shell');
  }, [awaitingRoute, modelBootKey]);
  const fastCapable = known?.fastCapable ?? sourceFastCapable;
  const preferred = preferredModelParameters(known, modelParameters || {});
  // No service tier on an active Fast route means priority, even if the catalog remembers Ultrafast.
  const selectedModelParameters =
    sessionId && modelOffersUltrafast(known)
      ? { ...preferred, serviceTier: modelParameters?.serviceTier ?? 'priority' }
      : preferred;
  const defaultContextWindow = known ? modelContextWindow(known) : 0;
  const maxContextWindow = known ? modelMaxContextWindow(known) : 0;
  const contextDefaultPercent = defaultContextPercent(defaultContextWindow, maxContextWindow);
  // A draft starts on the model's saved setting (session creation applies it); a session that records no
  // Context of its own runs at the model's default window.
  const unsetContextPercent = (onDraftModelSelection && Number(known?.savedContextPercent)) || contextDefaultPercent;
  const normalizedContextPercent = contextSliderPercent(Number(contextPercent) || unsetContextPercent);
  const exactContextTokens = routedExactContextTokens(selectedContextTokens, defaultContextWindow, maxContextWindow);
  const unsetExactTokens =
    onDraftModelSelection && !Number(contextPercent) && !selectedContextTokens
      ? routedExactContextTokens(known?.savedContextTokens, defaultContextWindow, maxContextWindow)
      : 0;
  const shownExactTokens = exactContextTokens || unsetExactTokens;
  const contextTokens =
    shownExactTokens ||
    contextTokensForPercent(normalizedContextPercent, {
      defaultPercent: contextDefaultPercent,
      defaultTokens: defaultContextWindow,
      maxTokens: maxContextWindow,
    });
  const exactContextField = exactContextTokens ? { contextTokens: exactContextTokens } : {};
  // Only a Context the route records travels with another change: the window shown for none is not a choice,
  // and a write would save it as the model's setting and the next draft's.
  const ownContextPercent = Number(contextPercent) ? normalizedContextPercent : undefined;
  const ownContextFields = {
    ...(ownContextPercent ? { contextPercent: ownContextPercent } : {}),
    ...exactContextField,
  };
  const routedModelParameters = routeModelParameters(selectedModelParameters, maxContextWindow);
  const routedParameterFields = Object.keys(routedModelParameters).length
    ? { modelParameters: routedModelParameters }
    : {};
  const routeEffort = routeEffortState({
    route: routeEffortInput,
    known,
    agentTier,
    notApplicable,
    autoOn: autoEffortRoute.autoEffort?.enabled === true,
  });
  const displayEffort = routeEffort.effort;
  const fastControlVisible = shouldShowFastControl(fastCapable, known?.fastCapable) && !notApplicable.has('fast');
  const fastAvailable = fastControlVisible && modelFastAvailable(known, displayEffort, selectedModelParameters);
  const selectableModels = useMemo(
    () =>
      listedModels(
        filterConfiguredModels(catalogModels, providerSetup, providerSetupError),
        catalogModels,
        providerSetup
      ),
    [catalogModels, providerSetup, providerSetupError]
  );
  const providerNames = useMemo(
    () => catalogProviderNames(catalogModels, customProviderDisplayNames(providerSetup)),
    [catalogModels, providerSetup]
  );
  // Without a provider there is nothing to select from: the trigger leads to the providers instead of a list.
  const connectsProvider = !known && !agentRoute && nothingToRunOn;
  // A route the loaded catalog does not know at all stays "Select model": an
  // unknown/retired persisted id must never read as a selectable model.
  const unknownModelName = connectsProvider ? t('Connect a provider') : t('Select model');
  const knownModelName = known ? modelDisplayName(known.model, known.provider, known.display || '') : unknownModelName;
  const triggerModel = agentRoute ? agentRoute.display : knownModelName;

  useEffect(() => {
    if (model && !known && !startupCatalogSettled) return;
    reportBootSurfaceStage('model-controls', modelBootKey, 'data');
  }, [model, known, modelBootKey, startupCatalogSettled]);

  const route = async (
    selection: DesktopModelSelection,
    modelChoice = false,
    write = () => window.mixdogDesktop.setModelRoute(selection, sessionId) as Promise<unknown>
  ) => {
    if (modelDisabled) return false;
    if (onDraftModelSelection) {
      onDraftModelSelection(selection);
      return true;
    }
    const token = begin(selection);
    latestRouteToken.current = token;
    let mark: DesktopStreamPosition | null = null;
    let applied = false;
    try {
      // The answer only says the write was taken: the value shown is the stream's (useModelSelection).
      const answered = await invokeResult(write);
      if (answered !== undefined) {
        applied = true;
        mark = await streamMarkAfterCall(sessionId);
        if (latestRouteToken.current === token) {
          onRoutePreferenceApplied?.(selection, modelChoice ? { modelChoice: true } : undefined);
        }
      }
    } finally {
      settle(token, mark);
    }
    return applied;
  };
  const chooseModel = (option: DesktopModelOption) =>
    route(
      modelChoiceSelection(option, {
        provider,
        model: pickerModel,
        effort: pickerModel === model ? effort : displayEffort,
        fast,
        effortAuto,
        modelParameters: selectedModelParameters,
        contextPercent: ownContextPercent,
        exactContextField,
      }),
      !(option.provider === provider && option.model === pickerModel)
    );
  // The /model row menu saves through Model management's own capability; the
  // list updates at once and the re-read that follows confirms it.
  const setModelPreference = async (option: DesktopModelOption, change: Omit<ModelPreferenceChange, 'model'>) => {
    const api = window.mixdogDesktop;
    const saved: ModelPreferenceChange = { model: option.model, ...change };
    setModels((current) => applyModelPreferenceToModels(current, option.provider, saved));
    setProviderSetup((current: unknown) => applyModelPreferenceToSetup(current, option.provider, saved));
    try {
      await api.invokeCapability({ capability: 'setModelPreferences', args: [option.provider, [saved]] });
      invalidateSidebarReferenceForMutation('setModelPreferences');
      invalidateCapabilitySettings(api, 'setModelPreferences');
    } catch (reason) {
      console.warn('[model-catalog] saving model preference failed', reason);
      invalidateSharedModelCatalogRequest();
    }
  };
  const changeSpeed = async (speed: RouteSpeed) => {
    if (tuningDisabled) return;
    const offersTier = modelOffersUltrafast(known);
    const next = speedRouteFields(speed, modelParameters ?? {}, offersTier);
    await route(
      {
        provider,
        model,
        ...(effort ? { effort } : {}),
        fast: next.fast,
        ...carriedEffortAutoField,
        modelParameters: routeModelParameters(next.modelParameters, maxContextWindow),
        ...ownContextFields,
      },
      false,
      offersTier ? undefined : () => window.mixdogDesktop.setFast(next.fast, sessionId)
    );
  };
  const changeEffort = async (effort: string) => {
    if (tuningDisabled) return;
    const nextFast = fastCapable ? modelFastAvailable(known, effort, selectedModelParameters) && fast : undefined;
    // A picked level is explicit: it turns the route's Auto effort off (the
    // runtime's setEffort does the same), or Auto would replace it next turn.
    const pickedEffortAuto = hostRouteAutoEffort() ? { effortAuto: false } : {};
    await route(
      {
        provider,
        model: pickerModel,
        effort,
        ...(nextFast === undefined ? {} : { fast: nextFast }),
        ...pickedEffortAuto,
        modelParameters: routeModelParameters(modelParameters ?? {}, maxContextWindow),
        ...ownContextFields,
      },
      false,
      pickerModel !== model || (nextFast === false && fast)
        ? undefined
        : async () => {
            const result = await window.mixdogDesktop.invokeCapability<string | false>({
              capability: 'setEffort',
              args: [effort],
              ...(sessionId ? { sessionId } : {}),
            });
            if (result.value === false) throw new Error(`Effort ${effort} is not available for ${provider}/${model}`);
            return result;
          }
    );
  };

  const changeContext = async (nextContextPercent: number, nextContextTokens?: number) => {
    if (!known || !maxContextWindow || tuningDisabled) return;
    await route({
      provider,
      model,
      ...(effort ? { effort } : {}),
      ...(fastControlVisible ? { fast: fast } : {}),
      ...carriedEffortAutoField,
      ...routedParameterFields,
      contextPercent: nextContextPercent,
      ...(nextContextTokens ? { contextTokens: nextContextTokens } : {}),
    });
  };
  // This route's Auto reasoning switch: the route changes, never the master.
  const changeAutoEffort = async (enabled: boolean) => {
    if (!known || tuningDisabled || !provider || !model) return;
    const selection: DesktopModelSelection = {
      provider,
      model,
      ...(effort ? { effort } : {}),
      ...(fastControlVisible ? { fast: fast } : {}),
      effortAuto: enabled,
      ...routedParameterFields,
      ...ownContextFields,
    };
    if (onDraftModelSelection) {
      onDraftModelSelection(selection);
      return;
    }
    await route(selection);
  };
  const changeModelParameter = async (id: string, value: string) => {
    if (!known || tuningDisabled) return;
    const nextModelParameters = { ...selectedModelParameters, [id]: value };
    const nextFast = fastControlVisible ? modelFastAvailable(known, effort, nextModelParameters) && fast : undefined;
    await route({
      provider,
      model,
      ...(effort ? { effort } : {}),
      ...(nextFast === undefined ? {} : { fast: nextFast }),
      ...carriedEffortAutoField,
      modelParameters: routeModelParameters(nextModelParameters, maxContextWindow),
      ...ownContextFields,
    });
  };

  if (loadingRoute)
    return (
      <div className="route-controls">
        <InitialSurface variant="control" />
      </div>
    );
  return (
    <div className="route-controls">
      <RouteEditor
        models={selectableModels}
        providerNames={providerNames}
        provider={provider}
        model={pickerModel}
        triggerModel={triggerModel}
        effort={displayEffort}
        turnEffort={notApplicable.has('effort') ? '' : turnEffort}
        effortOptions={notApplicable.has('effort') ? [] : known?.effortOptions || []}
        fast={fast && !notApplicable.has('fast')}
        fastVisible={fastControlVisible}
        fastAvailable={fastAvailable}
        contextVisible={maxContextWindow > 0 && !notApplicable.has('contextWindow')}
        contextPercent={normalizedContextPercent}
        contextDefaultPercent={contextDefaultPercent}
        contextTokens={contextTokens}
        contextExactTokens={shownExactTokens}
        contextMaxTokens={maxContextWindow}
        contextDefaultTokens={defaultContextWindow}
        modelParameterOptions={known?.modelParameterOptions || []}
        modelParameters={selectedModelParameters}
        catalogLoaded={catalogLoaded}
        catalogRefreshing={catalogRefreshing}
        catalogError={catalogError}
        providerSetupError={providerSetupError}
        modelDisabled={modelDisabled}
        tuningDisabled={tuningDisabled}
        tooltip={
          catalogLoaded && selectableModels.length === 0 ? t('Add a provider to load models') : t('Choose model')
        }
        onSelectModel={chooseModel}
        onChangeEffort={(value) => void changeEffort(value)}
        onChangeSpeed={(speed) => void changeSpeed(speed)}
        onChangeContext={(value, tokens) => void changeContext(value, tokens)}
        onChangeModelParameter={(id, value) => void changeModelParameter(id, value)}
        onOpenProviders={() => onOpenSettings('providers')}
        connectsProvider={connectsProvider}
        onOpenModelManagement={(target) => {
          // An agent's models are managed where the agent is: its card among the providers.
          if (target && agentProvider(target)) {
            onOpenSettings('providers');
            return;
          }
          if (target) requestModelManagementProvider(target);
          onOpenSettings('model-management');
        }}
        onSetModelPreference={setModelPreference}
        onOpenModelPane={() => {
          releaseSettledModelCatalogRequest();
          void loadCatalog();
        }}
        autoEffort={autoEffortRoute.autoEffort}
        onChangeAutoEffort={autoEffortRoute.onChangeAutoEffort}
        onOpenSheet={autoEffortRoute.onOpenSheet}
        sessionChoices={sessionChoices}
        answersModelPickerRequests={answersModelPickerRequests}
        align={sheetAlign}
        placement={sheetPlacement}
        triggerRowLabel={triggerRowLabel}
      />
    </div>
  );
});
