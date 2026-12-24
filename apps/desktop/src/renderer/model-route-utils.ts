import type { DesktopModelOption } from '../shared/contract';
import { agentRouteFields } from '../shared/desktop-transcript-limits';
import { record, rows, type UnknownRecord } from './record-utils';
import { readEffortAuto, type EffortAutoState } from './route-auto-effort';

type ParsedModelRef = {
  route: string;
  effort: string;
  fast: boolean;
  /** Explicit per-route Auto reasoning; `+noauto` turns it off, absent stays undefined. */
  effortAuto: EffortAutoState;
  modelParameters: Record<string, string>;
};

/** `+noauto` route suffix: this route opts out of Auto reasoning (the stored
 *  form of `effortAuto: false`, next to `+fast`). */
const NO_AUTO_EFFORT_SUFFIX = '+noauto';
const FAST_SUFFIX = '+fast';

export function parseModelRef(ref: string): ParsedModelRef {
  const raw = String(ref || '');
  const queryAt = raw.indexOf('?');
  let route = queryAt >= 0 ? raw.slice(0, queryAt) : raw;
  const modelParameters = queryAt >= 0 ? Object.fromEntries(new URLSearchParams(raw.slice(queryAt + 1))) : {};
  let effortAuto: EffortAutoState;
  if (route.endsWith(NO_AUTO_EFFORT_SUFFIX)) {
    effortAuto = false;
    route = route.slice(0, -NO_AUTO_EFFORT_SUFFIX.length);
  }
  let fast = false;
  if (route.endsWith(FAST_SUFFIX)) {
    fast = true;
    route = route.slice(0, -FAST_SUFFIX.length);
  }
  let effort = '';
  const slash = route.indexOf('/');
  if (slash > 0) {
    const at = route.lastIndexOf('@');
    if (at > slash) {
      effort = route.slice(at + 1);
      route = route.slice(0, at);
    }
  }
  return { route, effort, fast, effortAuto, modelParameters };
}

/** Core default clamping order: `high`, else nearest supported level (ties break lower). */
const EFFORT_FALLBACK_ORDER = ['high', 'medium', 'xhigh', 'low', 'max', 'minimal', 'ultra', 'none'] as const;

/** Explicit effort to submit when choosing a model in the picker (not for picking
 *  an effort). Keeps the effort on screen for the same model, then the host's saved
 *  effort, then the picker's memory of an earlier pick; returns `undefined` when
 *  nobody chose a level so the core resolver decides without storing a default. */
export function effortForModelChoice({
  values,
  sameModel,
  current,
  saved,
  remembered,
}: {
  values: string[];
  sameModel: boolean;
  current?: string;
  saved?: string | null;
  remembered?: string;
}): string | undefined {
  const candidates = [sameModel ? current : '', saved, remembered];
  return candidates.find((candidate) => candidate && values.includes(candidate)) || undefined;
}

/** Display/effective effort for a model when the route carries no explicit choice. */
export function preferredModelEffort(
  model: DesktopModelOption | undefined,
  { includeSaved = true }: { includeSaved?: boolean } = {}
): string | undefined {
  if (!model?.effortOptions.length) return undefined;
  const values = model.effortOptions.map((entry) => entry.value);
  if (includeSaved && model.savedEffort && values.includes(model.savedEffort)) {
    return model.savedEffort;
  }
  if ('resolvedEffort' in model) {
    return model.resolvedEffort && values.includes(model.resolvedEffort) ? model.resolvedEffort : undefined;
  }
  return defaultEffortLevel(values);
}

/** The level the core defaults to among `values` (EFFORT_FALLBACK_ORDER), else the first. */
export function defaultEffortLevel(values: ReadonlyArray<string>): string {
  return EFFORT_FALLBACK_ORDER.find((value) => values.includes(value)) || values[0] || '';
}

export type RouteSpeed = 'standard' | 'fast' | 'ultrafast';

/** Speed tiers are product terms: every UI language shows these English names. */
export const ROUTE_SPEED_NAMES: Record<RouteSpeed, string> = {
  standard: 'Standard',
  fast: 'Fast',
  ultrafast: 'Ultrafast',
};

/** A model offers Ultrafast only through the `serviceTier` parameter entry. */
export function modelOffersUltrafast(model: DesktopModelOption | undefined): boolean {
  return (model?.modelParameterOptions || []).some(
    (parameter) => parameter.id === 'serviceTier' && parameter.options.some((option) => option.value === 'ultrafast')
  );
}

export function routeSpeed(fast: boolean, modelParameters: Record<string, string> = {}): RouteSpeed {
  if (!fast) return 'standard';
  return modelParameters.serviceTier === 'ultrafast' ? 'ultrafast' : 'fast';
}

/** The route fields a speed choice selects: `fast` plus the service tier. */
export function speedRouteFields(
  speed: RouteSpeed,
  modelParameters: Record<string, string>,
  offersTier: boolean
): { fast: boolean; modelParameters: Record<string, string> } {
  if (!offersTier || speed === 'standard') return { fast: speed !== 'standard', modelParameters };
  return {
    fast: true,
    modelParameters: { ...modelParameters, serviceTier: speed === 'ultrafast' ? 'ultrafast' : 'priority' },
  };
}

export function preferredModelParameters(
  model: DesktopModelOption | undefined,
  current: Record<string, string> = {}
): Record<string, string> {
  if (!model) return {};
  const defaults = {
    ...(model.defaultModelParameters || {}),
    ...(model.savedModelParameters || {}),
    ...current,
  };
  return Object.fromEntries(
    (model.modelParameterOptions || []).flatMap((definition) => {
      const value = defaults[definition.id];
      if (value && definition.options.some((option) => option.value === value)) {
        return [[definition.id, value]];
      }
      const fallback = definition.options[0]?.value;
      return fallback ? [[definition.id, fallback]] : [];
    })
  );
}

/** The effort the core resolved for a model: its trimmed name, or null when it names none (null, blank, not text). */
export function readResolvedEffort(value: unknown): string | null {
  return (typeof value === 'string' && value.trim()) || null;
}

export function routeOption(value: UnknownRecord): DesktopModelOption {
  const model = String(value.id || value.model || '');
  const effortOptions = rows(value.effortOptions).flatMap((entry) => {
    const optionValue = String(entry.value || '');
    if (!optionValue) return [];
    return [{ value: optionValue, label: String(entry.label || optionValue) }];
  });
  const savedEffort = String(value.savedEffort || '');
  const hasResolvedEffort = 'resolvedEffort' in value;
  const resolvedEffort = readResolvedEffort(value.resolvedEffort);
  const savedFast = typeof value.savedFast === 'boolean' ? value.savedFast : undefined;
  const savedEffortAuto = readEffortAuto(value.savedEffortAuto);
  const fastCapable = value.fastCapable === true;
  const fastEfforts = Array.isArray(value.fastEfforts)
    ? value.fastEfforts.map((entry) =>
        String(entry || '')
          .trim()
          .toLowerCase()
      )
    : undefined;
  const modelParameterOptions = Array.isArray(value.modelParameterOptions)
    ? (value.modelParameterOptions as DesktopModelOption['modelParameterOptions'])
    : [];
  return {
    provider: String(value.provider || ''),
    model,
    display: String(value.display || value.name || model),
    effortOptions,
    fastCapable,
    ...(fastEfforts ? { fastEfforts } : {}),
    fastPreferred: fastCapable && (value.fastPreferred === true || savedFast === true),
    ...(savedEffort ? { savedEffort } : {}),
    ...(hasResolvedEffort ? { resolvedEffort } : {}),
    ...(savedFast === undefined ? {} : { savedFast }),
    ...(savedEffortAuto === undefined ? {} : { savedEffortAuto }),
    ...(value.supportsVision === true ? { supportsVision: true } : {}),
    ...(typeof value.supportsAudioInput === 'boolean' ? { supportsAudioInput: value.supportsAudioInput } : {}),
    ...(typeof value.supportsVideoInput === 'boolean' ? { supportsVideoInput: value.supportsVideoInput } : {}),
    ...(value.defaultFast === true ? { defaultFast: true } : {}),
    ...(value.autoEffortCapable === true ? { autoEffortCapable: true } : {}),
    ...agentRouteFields(value),
    modelParameterOptions,
    parameterVariants: Array.isArray(value.parameterVariants)
      ? (value.parameterVariants as Array<Record<string, string>>)
      : [],
    defaultModelParameters: record(value.defaultModelParameters) as Record<string, string>,
    savedModelParameters: record(value.savedModelParameters) as Record<string, string>,
  };
}
