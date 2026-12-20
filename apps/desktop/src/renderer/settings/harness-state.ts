import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { showLocalizedErrorToast } from '../desktop-toasts';
import { errorMessage } from '../editor-pane-session-errors';
import { record } from '../record-utils';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { type CapabilityApi, type PanelContext, sectionLoaded, text } from './capability-data';
import { type HarnessMutationOutcome, useInstructionFiles } from './harness-instruction-files';
import {
  blockKey,
  effectiveToolLoading,
  HARNESS_TOOL_CLASSES,
  type HarnessCategoryKey,
  type HarnessClassDisabledTools,
  type HarnessClassToolLoading,
  type HarnessMeta,
  type HarnessMetaPatch,
  type HarnessPreviewOptions,
  type HarnessPreviewResult,
  type HarnessResetCategoryResult,
  type HarnessTool,
  type HarnessToolClass,
  type HarnessToolLoading,
  type InstructionFile,
  type InstructionGroup,
  type InstructionSaveInput,
  isBlockDisabled as isBlockDisabledInMeta,
  isToolDisabled,
  isToolDisabledForClass,
  type ModelRuleDraft,
  type ModelRulePreview,
  type ModelRuleTarget,
  parseHarnessMeta,
  parseHarnessPreview,
  parseHarnessTools,
  parseModelRulePreview,
  removeClassDisabledTools,
  removeClassToolLoading,
  type SystemRuleDraft,
  updateClassDisabledTools,
  updateClassToolLoading,
  updateDisabledBlocks,
  updateGroupOrder,
} from './harness-types';

export type { HarnessMutationOutcome } from './harness-instruction-files';

interface CachedToolList {
  generation: number;
  tools: HarnessTool[];
}

const toolListCache = new WeakMap<object, CachedToolList>();
const toolCacheSeq = new WeakMap<object, number>();
const toolPrefetches = new WeakMap<object, number>();
let toolCacheGeneration = 0;
const boundToolCacheWindows = new WeakSet<object>();

function ensureToolCacheInvalidation(): void {
  if (typeof window === 'undefined' || boundToolCacheWindows.has(window)) return;
  boundToolCacheWindows.add(window);
  subscribeSetupChanges(() => {
    toolCacheGeneration += 1;
  });
}

function readCachedTools(api: CapabilityApi): HarnessTool[] | undefined {
  ensureToolCacheInvalidation();
  const entry = toolListCache.get(api);
  return entry && entry.generation === toolCacheGeneration ? entry.tools : undefined;
}

async function listHarnessTools(
  api: CapabilityApi,
  invoke: NonNullable<CapabilityApi['invokeCapability']>
): Promise<HarnessTool[]> {
  ensureToolCacheInvalidation();
  const generation = toolCacheGeneration;
  const seq = (toolCacheSeq.get(api) ?? 0) + 1;
  toolCacheSeq.set(api, seq);
  const result = await invoke<unknown>({ capability: 'listHarnessTools', args: [] });
  const parsed = parseHarnessTools(result?.value);
  if (toolCacheGeneration === generation && toolCacheSeq.get(api) === seq) {
    toolListCache.set(api, { generation, tools: parsed });
  }
  return parsed;
}

/** Fills the tool list ahead of the Tool use page, so it opens on its rows. */
export function prefetchHarnessTools(api: CapabilityApi | undefined): void {
  const invoke = api?.invokeCapability;
  if (!api || !invoke) return;
  ensureToolCacheInvalidation();
  if (readCachedTools(api) || toolPrefetches.get(api) === toolCacheGeneration) return;
  const generation = toolCacheGeneration;
  toolPrefetches.set(api, generation);
  void listHarnessTools(api, invoke.bind(api))
    .catch(() => undefined)
    .finally(() => {
      if (toolPrefetches.get(api) === generation) toolPrefetches.delete(api);
    });
}

function isMetaRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

export interface HarnessControllerOptions {
  loadTools?: boolean;
}

export interface HarnessController {
  files: InstructionFile[];
  meta: HarnessMeta;
  tools: HarnessTool[];
  loading: boolean;
  loadingTools: boolean;
  error: string;
  toolsError: string;
  busy: boolean;
  /** A category reset is in flight: meta edits wait for it, since one queued behind it would overwrite it. */
  resetting: boolean;
  fileFor(group: InstructionGroup, id: string): InstructionFile | undefined;
  filesFor(group: InstructionGroup): InstructionFile[];
  isBlockDisabled(group: string, id: string): boolean;
  toggleBlock(group: string, id: string, enabled: boolean): Promise<HarnessMeta | undefined>;
  setGroupBlocksEnabled(group: string, ids: readonly string[], enabled: boolean): Promise<HarnessMeta | undefined>;
  /** Writes only `classDisabledTools[toolClass]`. */
  toggleClassTool(toolClass: HarnessToolClass, toolId: string, enabled: boolean): Promise<HarnessMeta | undefined>;
  /** Writes only `classToolLoading[toolClass]`; off or locked tools stay where they are. */
  setClassToolLoading(
    toolClass: HarnessToolClass,
    toolId: string,
    loading: HarnessToolLoading
  ): Promise<HarnessMeta | undefined>;
  /** Drops the class's own list and loading overrides so it follows the defaults again. */
  resetClassTools(toolClass: HarnessToolClass): Promise<HarnessMeta | undefined>;
  saveGroupOrder(group: string, ids: readonly string[]): Promise<HarnessMeta | undefined>;
  saveInstruction(input: InstructionSaveInput): Promise<HarnessMutationOutcome<InstructionFile>>;
  resetInstruction(
    group: InstructionGroup,
    id: string,
    expectedRevision?: string
  ): Promise<HarnessMutationOutcome<InstructionFile>>;
  saveModelRule(draft: ModelRuleDraft): Promise<HarnessMutationOutcome<InstructionFile>>;
  deleteModelRule(id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>>;
  /** Creates a custom system rule without `id`, or updates the custom rule with that `id`. */
  saveSystemRule(draft: SystemRuleDraft): Promise<HarnessMutationOutcome<InstructionFile>>;
  deleteSystemRule(id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>>;
  resetCategory(category: HarnessCategoryKey): Promise<HarnessResetCategoryResult | undefined>;
  fetchPreview(options?: HarnessPreviewOptions): Promise<HarnessPreviewResult | null>;
  /** The routes a model rule's target reaches now, and its values no longer configured. */
  previewModelRuleMatches(target: ModelRuleTarget): Promise<ModelRulePreview | null>;
  reload(): Promise<void>;
}

function sameList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function sameOrder(left: Readonly<Record<string, string[]>>, right: Readonly<Record<string, string[]>>): boolean {
  const leftKeys = Object.keys(left);
  const rightKeys = Object.keys(right);
  return (
    leftKeys.length === rightKeys.length && leftKeys.every((key) => key in right && sameList(left[key], right[key]))
  );
}

function sameClassLists(left: HarnessClassDisabledTools, right: HarnessClassDisabledTools): boolean {
  return HARNESS_TOOL_CLASSES.every((toolClass) => {
    const leftList = left[toolClass];
    const rightList = right[toolClass];
    return leftList && rightList ? sameList(leftList, rightList) : leftList === rightList;
  });
}

function sameClassLoading(left: HarnessClassToolLoading = {}, right: HarnessClassToolLoading = {}): boolean {
  return HARNESS_TOOL_CLASSES.every((toolClass) => {
    const leftMap = left[toolClass] ?? {};
    const rightMap = right[toolClass] ?? {};
    const leftKeys = Object.keys(leftMap);
    return (
      leftKeys.length === Object.keys(rightMap).length && leftKeys.every((name) => leftMap[name] === rightMap[name])
    );
  });
}

function sameMeta(left: HarnessMeta, right: HarnessMeta): boolean {
  return (
    sameList(left.disabledBlocks, right.disabledBlocks) &&
    sameList(left.disabledTools, right.disabledTools) &&
    sameClassLists(left.classDisabledTools, right.classDisabledTools) &&
    sameClassLoading(left.classToolLoading, right.classToolLoading) &&
    sameOrder(left.order, right.order)
  );
}

function applyMetaToTools(tools: readonly HarnessTool[], meta: HarnessMeta): HarnessTool[] {
  return tools.map((tool) => ({
    ...tool,
    disabled: !tool.automatic && isToolDisabled(meta, tool.id),
  }));
}

function cleanPreviewOptions(options?: HarnessPreviewOptions): HarnessPreviewOptions | undefined {
  if (!options) return undefined;
  const cleaned: HarnessPreviewOptions = {};
  if (options.role) cleaned.role = options.role;
  const provider = options.provider?.trim();
  if (provider) cleaned.provider = provider;
  const model = options.model?.trim();
  if (model) cleaned.model = model;
  const projectId = options.projectId?.trim();
  if (projectId) cleaned.projectId = projectId;
  return Object.keys(cleaned).length > 0 ? cleaned : undefined;
}

/** Shared state and mutation controller for the Harness configuration pages.
 *  `CapabilitySettings.run` already broadcasts `announceSetupChange('settings_changed')`
 *  for every harness mutation, so this hook avoids emitting a duplicate window event. */
export function useHarnessController(context: PanelContext, options: HarnessControllerOptions = {}): HarnessController {
  const { api, data, pending, run, refreshHarness, active } = context;
  const loadTools = options.loadTools === true;
  const visible = active !== false;

  const filesError = text(record(data.instructionFiles).error);
  const metaError = text(record(data.harnessMeta).error);
  const metaReady = sectionLoaded(data, 'harnessMeta') && !metaError && isMetaRecord(data.harnessMeta);

  const mountedRef = useRef(true);
  const {
    files,
    fileFor,
    filesFor,
    saveInstruction,
    resetInstruction,
    saveModelRule,
    deleteModelRule,
    saveSystemRule,
    deleteSystemRule,
  } = useInstructionFiles(context, filesError, mountedRef);
  const [meta, setMeta] = useState<HarnessMeta>(() => parseHarnessMeta(metaReady ? data.harnessMeta : null));
  const [tools, setTools] = useState<HarnessTool[]>(() => {
    const cached = loadTools && api ? readCachedTools(api) : undefined;
    if (!cached) return [];
    return metaReady ? applyMetaToTools(cached, parseHarnessMeta(data.harnessMeta)) : cached;
  });
  const [loadingTools, setLoadingTools] = useState(() => loadTools && visible && Boolean(api?.invokeCapability));
  const [toolsError, setToolsError] = useState('');

  const metaRef = useRef(meta);
  const metaReadyRef = useRef(metaReady);
  metaReadyRef.current = metaReady;
  const metaSeqRef = useRef(0);
  const pendingMetaRef = useRef(0);
  const resettingRef = useRef(false);
  const [resetting, setResetting] = useState(false);
  const toolsSeqRef = useRef(0);
  const toolsRef = useRef(tools);
  toolsRef.current = tools;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!metaReady || pendingMetaRef.current > 0) return;
    const parsed = parseHarnessMeta(data.harnessMeta);
    metaRef.current = parsed;
    setMeta(parsed);
    if (toolsRef.current.length > 0) {
      setTools((previous) => applyMetaToTools(previous, parsed));
    }
  }, [data.harnessMeta, metaReady]);

  const fetchTools = useCallback(async () => {
    const invoke = api?.invokeCapability;
    if (!api || !invoke) return;
    const seq = ++toolsSeqRef.current;
    setLoadingTools(true);
    try {
      const parsed = await listHarnessTools(api, invoke.bind(api));
      if (!mountedRef.current || seq !== toolsSeqRef.current) return;
      setTools(pendingMetaRef.current > 0 ? applyMetaToTools(parsed, metaRef.current) : parsed);
      setToolsError('');
    } catch (reason) {
      if (!mountedRef.current || seq !== toolsSeqRef.current) return;
      setToolsError(errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === toolsSeqRef.current) setLoadingTools(false);
    }
  }, [api]);

  const reloadOnDemand = useCallback(async () => {
    if (loadTools) await fetchTools();
  }, [fetchTools, loadTools]);

  useEffect(() => {
    if (!visible) return;
    void reloadOnDemand();
  }, [reloadOnDemand, visible]);

  useEffect(() => {
    if (!visible || !loadTools) return undefined;
    return subscribeSetupChanges(() => {
      void reloadOnDemand();
    });
  }, [loadTools, reloadOnDemand, visible]);

  const reload = useCallback(async () => {
    await Promise.all([refreshHarness ? refreshHarness() : Promise.resolve(), reloadOnDemand()]);
  }, [refreshHarness, reloadOnDemand]);

  const patchMeta = useCallback(
    async (patch: HarnessMetaPatch): Promise<HarnessMeta | undefined> => {
      if (!metaReadyRef.current || resettingRef.current) return undefined;
      const previous = metaRef.current;
      const classToolLoading =
        patch.classToolLoading !== undefined ? patch.classToolLoading : previous.classToolLoading;
      const next: HarnessMeta = {
        disabledBlocks: patch.disabledBlocks !== undefined ? patch.disabledBlocks : previous.disabledBlocks,
        order: patch.order !== undefined ? patch.order : previous.order,
        disabledTools: previous.disabledTools,
        classDisabledTools:
          patch.classDisabledTools !== undefined ? patch.classDisabledTools : previous.classDisabledTools,
        ...(classToolLoading && Object.keys(classToolLoading).length > 0 ? { classToolLoading } : {}),
      };
      if (sameMeta(previous, next)) return previous;

      const seq = ++metaSeqRef.current;
      pendingMetaRef.current += 1;
      metaRef.current = next;
      setMeta(next);

      try {
        const raw = await run<unknown>('saveHarnessMeta', [patch], 'harness-meta', false, false, 'throw');
        if (raw === undefined) {
          if (mountedRef.current && seq === metaSeqRef.current) {
            metaRef.current = previous;
            setMeta(previous);
          }
          return undefined;
        }
        const saved = parseHarnessMeta(raw);
        if (mountedRef.current && seq === metaSeqRef.current) {
          metaRef.current = saved;
          setMeta(saved);
          void refreshHarness?.();
        }
        return saved;
      } catch (reason) {
        showLocalizedErrorToast(reason, { scope: 'harness' });
        if (mountedRef.current && seq === metaSeqRef.current) {
          metaRef.current = previous;
          setMeta(previous);
          void refreshHarness?.();
        }
        return undefined;
      } finally {
        pendingMetaRef.current = Math.max(0, pendingMetaRef.current - 1);
      }
    },
    [refreshHarness, run]
  );

  const setGroupBlocksEnabled = useCallback(
    (group: string, ids: readonly string[], enabled: boolean) => {
      const keys = ids.map((id) => blockKey(group, id));
      return patchMeta({ disabledBlocks: updateDisabledBlocks(metaRef.current.disabledBlocks, keys, enabled) });
    },
    [patchMeta]
  );

  const toggleBlock = useCallback(
    (group: string, id: string, enabled: boolean) => setGroupBlocksEnabled(group, [id], enabled),
    [setGroupBlocksEnabled]
  );

  const toggleClassTool = useCallback(
    (toolClass: HarnessToolClass, toolId: string, enabled: boolean) => {
      const target = toolId.trim().toLowerCase();
      const tool = toolsRef.current.find((entry) => entry.id.toLowerCase() === target);
      if (!target || tool?.automatic || tool?.featureBlocked || tool?.classLocked?.includes(toolClass)) {
        return Promise.resolve(undefined);
      }
      return patchMeta({
        classDisabledTools: updateClassDisabledTools(metaRef.current, toolClass, [toolId], enabled),
      });
    },
    [patchMeta]
  );

  const setClassToolLoading = useCallback(
    (toolClass: HarnessToolClass, toolId: string, loading: HarnessToolLoading) => {
      const meta = metaRef.current;
      const tool = toolsRef.current.find((entry) => entry.id === toolId);
      const current = tool && effectiveToolLoading(meta, tool, toolClass);
      if (
        !tool ||
        !current ||
        current === loading ||
        tool.featureBlocked ||
        isToolDisabledForClass(meta, toolClass, tool.id)
      ) {
        return Promise.resolve(undefined);
      }
      return patchMeta({ classToolLoading: updateClassToolLoading(meta, tool, toolClass, loading) });
    },
    [patchMeta]
  );

  const resetClassTools = useCallback(
    (toolClass: HarnessToolClass) => {
      const meta = metaRef.current;
      return patchMeta({
        classDisabledTools: removeClassDisabledTools(meta.classDisabledTools, toolClass),
        ...(meta.classToolLoading?.[toolClass] !== undefined
          ? { classToolLoading: removeClassToolLoading(meta.classToolLoading, toolClass) }
          : {}),
      });
    },
    [patchMeta]
  );

  const saveGroupOrder = useCallback(
    (group: string, ids: readonly string[]) =>
      patchMeta({ order: updateGroupOrder(metaRef.current.order, group, ids) }),
    [patchMeta]
  );

  const resetCategory = useCallback(
    async (category: HarnessCategoryKey): Promise<HarnessResetCategoryResult | undefined> => {
      resettingRef.current = true;
      setResetting(true);
      try {
        const raw = await run<unknown>('resetHarnessCategory', [category], 'harness-reset', false, false, 'throw');
        if (raw === undefined) return undefined;
        const source = record(raw);
        const nextMeta = parseHarnessMeta(source.meta);
        const removed = Array.isArray(source.removed)
          ? source.removed.filter((entry): entry is string => typeof entry === 'string')
          : [];
        if (mountedRef.current) {
          metaSeqRef.current += 1;
          metaRef.current = nextMeta;
          setMeta(nextMeta);
          setTools((current) => applyMetaToTools(current, nextMeta));
        }
        await reload();
        return { category, removed, meta: nextMeta };
      } catch (reason) {
        showLocalizedErrorToast(reason, { scope: 'harness' });
        return undefined;
      } finally {
        resettingRef.current = false;
        if (mountedRef.current) setResetting(false);
      }
    },
    [reload, run]
  );

  const fetchPreview = useCallback(
    async (previewOptions?: HarnessPreviewOptions): Promise<HarnessPreviewResult | null> => {
      const cleaned = cleanPreviewOptions(previewOptions);
      const raw = await run<unknown>(
        'previewHarness',
        cleaned ? [cleaned] : [],
        'harness-preview',
        false,
        true,
        'throw'
      );
      return raw === undefined ? null : parseHarnessPreview(raw);
    },
    [run]
  );

  const previewModelRuleMatches = useCallback(
    async (target: ModelRuleTarget): Promise<ModelRulePreview | null> => {
      const args = [target.provider, target.model, target.role, target.language];
      const raw = await run<unknown>('previewModelRuleMatches', args, 'model-rule-preview', false, true, 'throw');
      return raw === undefined ? null : parseModelRulePreview(raw);
    },
    [run]
  );

  const isBlockDisabled = useCallback((group: string, id: string) => isBlockDisabledInMeta(meta, group, id), [meta]);

  const loading =
    pending === 'settings-hydrating' ||
    (!sectionLoaded(data, 'instructionFiles') && !filesError) ||
    (!sectionLoaded(data, 'harnessMeta') && !metaError);
  const error = filesError || metaError || toolsError;
  const busy = Boolean(pending);

  return useMemo<HarnessController>(
    () => ({
      files,
      meta,
      tools,
      loading,
      loadingTools,
      error,
      toolsError,
      busy,
      resetting,
      fileFor,
      filesFor,
      isBlockDisabled,
      toggleBlock,
      setGroupBlocksEnabled,
      toggleClassTool,
      setClassToolLoading,
      resetClassTools,
      saveGroupOrder,
      saveInstruction,
      resetInstruction,
      saveModelRule,
      deleteModelRule,
      saveSystemRule,
      deleteSystemRule,
      resetCategory,
      fetchPreview,
      previewModelRuleMatches,
      reload,
    }),
    [
      busy,
      resetting,
      deleteModelRule,
      deleteSystemRule,
      error,
      fetchPreview,
      previewModelRuleMatches,
      fileFor,
      files,
      filesFor,
      isBlockDisabled,
      loading,
      loadingTools,
      meta,
      reload,
      resetCategory,
      resetClassTools,
      resetInstruction,
      saveGroupOrder,
      saveInstruction,
      saveModelRule,
      saveSystemRule,
      setClassToolLoading,
      setGroupBlocksEnabled,
      toggleBlock,
      toggleClassTool,
      toolsError,
      tools,
    ]
  );
}
