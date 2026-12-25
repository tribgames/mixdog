import type {
  DesktopModelSelection,
  DesktopOrchestrationMode,
  DesktopWorkflowState,
  SessionSnapshot,
} from '../shared/contract';
import type { RecordValue, Snapshot } from './desktop-types';
import { record } from './record-utils';
import { effortAutoField, needsLegacyAutoEffortConversion, resolveEffortAuto } from './route-auto-effort';
import { listPresetsShared } from './sidebar-reference-cache';
import { invokeOrHeld, sectionSourceOf } from './section-capabilities';
import { asRecord } from './text-format';

const DRAFT_PANE_PREFS_KEY = 'mixdog.desktop-draft-pane-prefs.v3';
const LEGACY_DRAFT_PANE_PREFS_KEY = 'mixdog.desktop-draft-pane-prefs.v2';
const ABANDONED_DRAFT_PANE_PREFS_KEY = 'mixdog.desktop-draft-pane-prefs.v1';
const LAST_NEW_TASK_PREFS_KEY = 'mixdog.desktop-last-new-task-prefs.v2';
const LEGACY_LAST_NEW_TASK_PREFS_KEY = 'mixdog.desktop-last-new-task-prefs.v1';
const PERSISTED_DRAFT_ENTRY_CAP = 24;
const SNAPSHOT_MODEL_SEED_CAP = 32;

export type DraftPanePrefs = {
  /** null keeps inheriting live; "" is an explicit No project. */
  projectPath: string | null;
  modelSelection: DesktopModelSelection | null;
  workflow: DesktopWorkflowState | null;
  orchestrationMode?: DesktopOrchestrationMode | null;
  /** The name the user gave this draft. Held in memory only: a reload or a
   *  phone relaunch starts the draft unnamed, so a stale name never lands on
   *  another task. Never seeds the next task. */
  title?: string | null;
};

/** The app's per-draft entries (useDraftPanePreferences), read where a draft's
 *  name must count as the user's work outside that hook (single-tab replacement). */
let liveDraftEntries: ReadonlyMap<string, DraftPanePrefs> = new Map();

export function bindLiveDraftEntries(entries: ReadonlyMap<string, DraftPanePrefs>): void {
  liveDraftEntries = entries;
}

export function draftHasName(draftKey: string): boolean {
  return Boolean(liveDraftEntries.get(draftKey)?.title);
}

/** What a draft actually paints and submits: the project is resolved.
 *  `modelSelection` is what the composer paints; `sentModelSelection` is that
 *  route when it has to travel with the first message (submittedDraftRoute). */
export type ResolvedDraftPrefs = DraftPanePrefs & {
  projectPath: string;
  sentModelSelection?: DesktopModelSelection | null;
};

/** The route a New task submit sends, if any, for that task alone. A draft that
 *  inherits the host's Main route sends none: the task starts on the route as
 *  the host holds it. So does a draft whose host has not said yet whether it
 *  holds one. Only a host known to hold none is sent the inherited pick. */
export function submittedDraftRoute(prefs: ResolvedDraftPrefs | null | undefined): DesktopModelSelection | null {
  return prefs?.sentModelSelection ?? null;
}

type CapabilityReader = Parameters<typeof listPresetsShared>[0];

/** The Main route a host holds: null when it has said it holds none, undefined
 *  while it has not answered. */
export type HostMainRoute = DesktopModelSelection | null | undefined;

const leadPresetOf = (presets: unknown): RecordValue =>
  record((Array.isArray(presets) ? presets : []).find((entry) => record(entry).id === 'workflow-lead'));

/** `{ fallbacks }` of the Lead preset (workflow-lead) in a presets list; nothing when it has none. */
export function leadFallbacksOf(presets: unknown): { fallbacks?: RecordValue[] } {
  const fallbacks = leadPresetOf(presets).fallbacks;
  return Array.isArray(fallbacks) && fallbacks.length ? { fallbacks: fallbacks as RecordValue[] } : {};
}

/** The Lead route the runtime uses for new sessions: the stored Lead preset
 *  (workflow-lead) when there is one, else the host's current route. */
export function leadRouteFrom(snapshotRoute: RecordValue, presets: unknown): RecordValue {
  const stored = leadPresetOf(presets);
  if (!stored.provider || !stored.model) return snapshotRoute;
  const { id: _id, name: _name, type: _type, tools: _tools, ...route } = stored;
  // The preset stores no context window: the host's resolved one stands only
  // for the same model, never another model's.
  const sameModel = snapshotRoute.provider === stored.provider && snapshotRoute.model === stored.model;
  const context = sameModel
    ? {
        ...(snapshotRoute.contextPercent === undefined ? {} : { contextPercent: snapshotRoute.contextPercent }),
        ...(snapshotRoute.contextTokens === undefined ? {} : { contextTokens: snapshotRoute.contextTokens }),
        ...(!stored.effort && snapshotRoute.effort ? { effectiveEffort: snapshotRoute.effort } : {}),
      }
    : {};
  return { ...context, ...route, ...leadFallbacksOf(presets) };
}

/** The Main (Lead) route a new task starts on, by the same rule the Workflows
 *  Lead row reads (`leadRouteFrom`): the window's shell snapshot can predate a
 *  Lead saved since. A list without a Lead preset does not say there is no Main
 *  model (an older config names another preset as its default), so the default
 *  the host names decides. */
export async function readHostMainRoute(api: CapabilityReader | undefined): Promise<HostMainRoute> {
  const result = await listPresetsShared(api);
  if (!result) return undefined;
  const complete = (route: RecordValue) =>
    route.provider && route.model ? (route as unknown as DesktopModelSelection) : null;
  const lead = complete(
    leadRouteFrom({ ...draftModelSelectionFromSnapshot(result.snapshot ?? undefined) }, result.value)
  );
  if (lead || !Array.isArray(result.value)) return lead ?? undefined;
  const status = record((await invokeOrHeld(api, { capability: 'getOnboardingStatus' }, sectionSourceOf(api)))?.value);
  if (!Object.hasOwn(status, 'default')) return undefined;
  const wanted = String(status.default ?? '')
    .trim()
    .toLowerCase();
  const named = (result.value as unknown[])
    .map(record)
    .find((preset) => wanted && [preset.id, preset.name].some((key) => String(key ?? '').toLowerCase() === wanted));
  return named ? complete(leadRouteFrom({}, [{ ...named, id: 'workflow-lead' }])) : null;
}

/** A first-touch entry: every field inherits live until the user stages it. */
export const emptyDraftPanePrefs = (): DraftPanePrefs => ({ projectPath: null, modelSelection: null, workflow: null });

function storedWorkflowPreferences(
  value: Record<string, unknown>
): Pick<DraftPanePrefs, 'workflow' | 'orchestrationMode'> {
  const workflow = asRecord(value.workflow) as DesktopWorkflowState | null;
  const solo = workflow?.id === 'solo';
  const cowork = workflow?.id === 'default' && workflow?.name === 'Cowork';
  const mode = value.orchestrationMode;
  let orchestrationMode: DesktopOrchestrationMode | undefined;
  if (typeof mode === 'string' && ['none', 'focused', 'balanced', 'swarm'].includes(mode)) {
    orchestrationMode = mode as DesktopOrchestrationMode;
  } else if (solo) orchestrationMode = 'none';
  else if (cowork) orchestrationMode = 'swarm';
  return {
    workflow: solo || cowork ? { ...workflow, id: 'default', name: 'Default' } : workflow,
    orchestrationMode,
  };
}

/** A legacy entry cannot separate "never chosen" from "No project", so its
 *  empty path re-enters the inheritance chain; only a current entry may carry
 *  the explicit empty. */
function storedProjectPath(value: unknown, legacy: boolean): string | null {
  if (typeof value !== 'string') return null;
  return legacy && !value.trim() ? null : value;
}

/** One persisted row (a draft entry or the last-used cache) back into memory. */
function storedDraftPanePrefs(value: Record<string, unknown>, legacy: boolean): DraftPanePrefs {
  return {
    projectPath: storedProjectPath(value.projectPath, legacy),
    modelSelection: asRecord(value.modelSelection) ? (value.modelSelection as unknown as DesktopModelSelection) : null,
    ...storedWorkflowPreferences(value),
  };
}

/** Re-resolving a STORED project against the catalog can fail to place it: an
 *  empty or not-yet-delivered phone catalog answers "". Persisting that empty
 *  turns a lost lookup into an explicit No project that then survives every
 *  reconnect and reboot, so a failed
 *  resolution RELEASES the entry back to inheritance. Only the user's own
 *  choice — an already-empty stored value — keeps No project. */
export function resolvedStoredProjectPath(stored: string, resolve: (candidate: string) => string): string | null {
  if (!stored) return '';
  return resolve(stored) || null;
}

/** Convert a persisted model selection from pre-update legacy `autoEffort` to
 *  explicit `effortAuto` once, stripping the legacy field. */
export function convertLegacyModelSelection(
  selection: DesktopModelSelection | null,
  legacySwitchOn: boolean
): DesktopModelSelection | null {
  if (!selection || !needsLegacyAutoEffortConversion(selection)) return selection;
  const effortAuto = resolveEffortAuto(selection, legacySwitchOn);
  const { autoEffort: _legacy, ...rest } = selection;
  return { ...rest, effortAuto };
}

/** Convert a persisted DraftPanePrefs entry's `modelSelection` once on load. */
export function convertDraftPanePrefs(prefs: DraftPanePrefs | null, legacySwitchOn: boolean): DraftPanePrefs | null {
  if (!prefs?.modelSelection) return prefs;
  const converted = convertLegacyModelSelection(prefs.modelSelection, legacySwitchOn);
  return converted === prefs.modelSelection ? prefs : { ...prefs, modelSelection: converted };
}

/** Whether any persisted draft entry or last-new-task entry needs one-time
 *  legacy `autoEffort` -> `effortAuto` conversion. */
export function storedDraftPrefsNeedConversion(
  last: DraftPanePrefs | null,
  rows: ReadonlyArray<readonly [string, DraftPanePrefs]>
): boolean {
  if (needsLegacyAutoEffortConversion(last?.modelSelection)) return true;
  return rows.some(([, entry]) => needsLegacyAutoEffortConversion(entry.modelSelection));
}

export const draftModelSelectionFromSnapshot = (
  snapshot: Snapshot | SessionSnapshot | undefined
): DesktopModelSelection | null => {
  // The host holds no shell snapshot until a session start publishes one (`getSnapshot` is null then, in Node too).
  if (!snapshot) return null;
  const provider = String(snapshot.provider || '');
  const model = String(snapshot.model || '');
  if (!provider || !model) return null;
  const effort = String(snapshot.effort || '');
  return {
    provider,
    model,
    ...(effort ? { effort } : {}),
    ...(typeof snapshot.fast === 'boolean' ? { fast: snapshot.fast } : {}),
    ...effortAutoField(snapshot.effortAuto, true),
    ...(snapshot.modelParameters ? { modelParameters: { ...snapshot.modelParameters } } : {}),
    ...(Number(snapshot.contextPercent) >= 10 ? { contextPercent: Number(snapshot.contextPercent) } : {}),
    ...(Number.isInteger(snapshot.contextTokens) && Number(snapshot.contextTokens) > 0
      ? { contextTokens: Number(snapshot.contextTokens) }
      : {}),
  };
};

/** An empty Lead (Main) route takes the model last used in a new task, once;
 *  nothing used leaves it empty (the composer then opens the model picker on
 *  send). A route that already has a model is never overwritten: the runtime
 *  applies the selection only while the route is still empty (compare-and-set,
 *  no read here to race a pick made meanwhile). Answers whether it applied and
 *  the Lead route in force afterwards (the winner when it was skipped). */
export async function backfillLeadRoute({
  last,
  setModelRoute,
}: {
  last: DraftPanePrefs | null;
  setModelRoute(selection: DesktopModelSelection): Promise<Snapshot>;
}): Promise<{ applied: boolean; route: DesktopModelSelection | null }> {
  const used = last?.modelSelection;
  if (!used?.provider || !used.model) return { applied: false, route: null };
  const route = draftModelSelectionFromSnapshot(await setModelRoute({ ...used, onlyIfEmpty: true }));
  return { applied: sameRouteModel(route, used), route };
}

const sameRouteModel = (a: DesktopModelSelection | null | undefined, b: DesktopModelSelection | null | undefined) =>
  Boolean(a && b && a.provider === b.provider && a.model === b.model);

/** A skipped backfill means another route already is the Lead route. The
 *  last-used cache that still holds the model the backfill tried (nobody staged
 *  another since) follows that route, so no window or phone keeps showing and
 *  submitting a stale model. Null when nothing changes. */
export function followLeadRoute(
  last: DraftPanePrefs | null,
  tried: DesktopModelSelection,
  route: DesktopModelSelection | null
): DraftPanePrefs | null {
  if (!last || !route || !sameRouteModel(last.modelSelection, tried) || sameRouteModel(route, tried)) return null;
  return { ...last, modelSelection: route };
}

/** The last-used cache from storage. `legacy` means a v1 key answered and the
 *  caller must write the current keys back right away. */
export function readStoredLastNewTaskPrefs(): { value: DraftPanePrefs | null; legacy: boolean } {
  const stored = window.localStorage.getItem(LAST_NEW_TASK_PREFS_KEY);
  const legacy = stored === null;
  const raw = legacy ? window.localStorage.getItem(LEGACY_LAST_NEW_TASK_PREFS_KEY) : stored;
  const value = raw ? asRecord(JSON.parse(raw)) : null;
  // v1 entries materialized inherited models; resolving them as explicit
  // choices resurfaced stale models, so they are abandoned wholesale.
  window.localStorage.removeItem(ABANDONED_DRAFT_PANE_PREFS_KEY);
  window.localStorage.removeItem(LEGACY_LAST_NEW_TASK_PREFS_KEY);
  return { value: value ? storedDraftPanePrefs(value, legacy) : null, legacy };
}

/** The per-draft entries from storage, retiring the legacy key. */
export function readStoredDraftPaneEntries(): { rows: Array<[string, DraftPanePrefs]>; legacy: boolean } {
  const stored = window.localStorage.getItem(DRAFT_PANE_PREFS_KEY);
  const legacy = stored === null;
  const raw = legacy ? window.localStorage.getItem(LEGACY_DRAFT_PANE_PREFS_KEY) : stored;
  window.localStorage.removeItem(LEGACY_DRAFT_PANE_PREFS_KEY);
  const parsed: unknown = raw ? JSON.parse(raw) : null;
  const rows: Array<[string, DraftPanePrefs]> = [];
  for (const row of Array.isArray(parsed) ? parsed : []) {
    const key = Array.isArray(row) && typeof row[0] === 'string' ? row[0] : '';
    const value = Array.isArray(row) ? asRecord(row[1]) : null;
    if (key && value) rows.push([key, storedDraftPanePrefs(value, legacy)]);
  }
  return { rows, legacy };
}

/** Prefs survive reloads: without persistence a restored pane layout showed
 *  fallback chrome until focused, then snapped to "Select model" because the
 *  freshly-seeded entry was empty. */
export function writeStoredDraftPanePrefs(entries: Map<string, DraftPanePrefs>, last: DraftPanePrefs | null): void {
  const rows = [...entries.entries()]
    .slice(-PERSISTED_DRAFT_ENTRY_CAP)
    .map(([key, { title: _title, ...prefs }]) => [key, prefs]);
  window.localStorage.setItem(DRAFT_PANE_PREFS_KEY, JSON.stringify(rows));
  if (last) window.localStorage.setItem(LAST_NEW_TASK_PREFS_KEY, JSON.stringify(last));
}

/** Explicit staging updates the inheritance source for FUTURE new tasks — but
 *  only the STAGED fields. Seeding the cache with an INFERRED project
 *  would freeze it as an explicit choice; only staged fields may enter it. */
export function stagedLastNewTaskPrefs(last: DraftPanePrefs | null, patch: Partial<DraftPanePrefs>): DraftPanePrefs {
  return {
    ...(last ?? emptyDraftPanePrefs()),
    ...(patch.projectPath === undefined ? {} : { projectPath: patch.projectPath }),
    ...(patch.modelSelection ? { modelSelection: patch.modelSelection } : {}),
    ...(patch.workflow ? { workflow: patch.workflow } : {}),
    ...(patch.orchestrationMode ? { orchestrationMode: patch.orchestrationMode } : {}),
  };
}

/** The engine-derived fallback is captured ONCE per draft: it follows the
 *  FOCUSED engine and is null while a session pane owns focus. */
export function rememberSnapshotModelSeed(
  seeds: Map<string, DesktopModelSelection>,
  draftKey: string,
  selection: DesktopModelSelection | null
): void {
  if (!draftKey || !selection || seeds.has(draftKey)) return;
  seeds.set(draftKey, selection);
  while (seeds.size > SNAPSHOT_MODEL_SEED_CAP) {
    const oldest = seeds.keys().next().value;
    if (oldest === undefined) break;
    seeds.delete(oldest);
  }
}

/** What a draft without a pick of its own paints: the host's Main route, the
 *  last pick when the host holds none, and until it answers the best guess. */
export function inheritedModelSelection(
  hostMainRoute: HostMainRoute,
  last: DraftPanePrefs | null,
  guess: DesktopModelSelection | null
): DesktopModelSelection | null {
  if (hostMainRoute) return hostMainRoute;
  return (hostMainRoute === undefined ? guess : null) ?? last?.modelSelection ?? null;
}

/** ONE display/restore rule for a draft's effective prefs (focused and
 *  unfocused): the entry's explicit values, with unset fields inheriting the
 *  last-used prefs. */
export function resolveDraftPrefs({
  entry,
  last,
  seed,
  snapshotDraftModelSelection,
  hostMainRoute,
  preferredDraftProjectPath,
  effectiveDraftProjectPath,
}: {
  entry: DraftPanePrefs | undefined;
  last: DraftPanePrefs | null;
  seed: DesktopModelSelection | undefined;
  snapshotDraftModelSelection: DesktopModelSelection | null;
  /** The Main route the host holds: what an unpicked draft paints and runs on. */
  hostMainRoute?: HostMainRoute;
  preferredDraftProjectPath: string;
  effectiveDraftProjectPath(candidate: unknown): string;
}): ResolvedDraftPrefs {
  // null = this pane never chose a project: keep inheriting the last cached
  // choice, then the registry's most recent project, so a catalog that
  // arrives after first paint still reaches the draft.
  const projectPath = entry?.projectPath ?? last?.projectPath ?? preferredDraftProjectPath;
  const modelSelection =
    entry?.modelSelection ?? inheritedModelSelection(hostMainRoute, last, seed ?? snapshotDraftModelSelection);
  return {
    projectPath: effectiveDraftProjectPath(projectPath),
    modelSelection,
    sentModelSelection: entry?.modelSelection ?? (hostMainRoute === null ? modelSelection : null),
    workflow: entry?.workflow ?? last?.workflow ?? null,
    orchestrationMode: entry?.orchestrationMode ?? last?.orchestrationMode ?? null,
    ...(entry?.title ? { title: entry.title } : {}),
  };
}

/** What the new task in place of a cleared conversation (/clear) starts from: that one's project and workflow. */
export function clearedSessionDraftPrefs(
  source: SessionSnapshot | Snapshot | null | undefined,
  inherited: DraftPanePrefs,
  effectiveDraftProjectPath: (candidate: string) => string
): DraftPanePrefs {
  return {
    projectPath: effectiveDraftProjectPath(
      String(source?.currentProject || source?.project || '') || inherited.projectPath || ''
    ),
    // The cleared session's model is not a pick made in the new draft: the
    // draft inherits the host's Main route (a session's own effort may be
    // older than a Lead edit and must not be written back over it).
    modelSelection: null,
    workflow:
      (asRecord(source?.workflow) ? (source?.workflow as unknown as DesktopWorkflowState) : null) ?? inherited.workflow,
    orchestrationMode: source?.orchestrationMode ?? inherited.orchestrationMode,
  };
}

/** After the catalog validates, every explicit stored project is re-resolved
 *  against it. An inheriting entry has nothing to re-resolve, and writing ""
 *  into it would convert it into an explicit No project. Mutates the map;
 *  returns whether anything changed. */
export function reresolveDraftEntries(
  entries: Map<string, DraftPanePrefs>,
  resolve: (candidate: string) => string
): boolean {
  let changed = false;
  for (const [key, prefs] of entries) {
    if (prefs.projectPath === null) continue;
    const projectPath = resolvedStoredProjectPath(prefs.projectPath, resolve);
    if (projectPath === prefs.projectPath) continue;
    entries.set(key, { ...prefs, projectPath });
    changed = true;
  }
  return changed;
}

/** Same rule for the last-used cache; answers the same object when unchanged. */
export function reresolvedLastNewTaskPrefs(
  last: DraftPanePrefs | null,
  resolve: (candidate: string) => string
): DraftPanePrefs | null {
  if (!last || last.projectPath === null) return last;
  const projectPath = resolvedStoredProjectPath(last.projectPath, resolve);
  return projectPath === last.projectPath ? last : { ...last, projectPath };
}
