import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopProjectSummary } from '../../shared/contract';
import { showLocalizedErrorToast } from '../desktop-toasts';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { record } from '../record-utils';
import { invokeOrHeld, sectionSourceOf } from '../section-capabilities';
import { subscribeSetupChanges } from '../setup-change-refresh';
import {
  adoptSidebarReferenceHost,
  loadSidebarReferences,
  publishSidebarProjects,
  readSidebarReference,
} from '../sidebar-reference-cache';
import {
  type CapabilityApi,
  type PanelContext,
  type RecordValue,
  rows,
  sectionLoaded,
  text,
} from './capability-data';
import {
  blockKey,
  COMMON_PROJECT_INSTRUCTION_ID,
  type HarnessCategoryKey,
  type HarnessMeta,
  type HarnessMetaPatch,
  type HarnessPreviewOptions,
  type HarnessPreviewResult,
  type HarnessResetCategoryResult,
  type HarnessTool,
  type InstructionFile,
  type InstructionGroup,
  type InstructionSaveInput,
  isBlockDisabled as isBlockDisabledInMeta,
  isToolDisabled,
  type ModelRuleDraft,
  type ProjectInstructionDraft,
  parseHarnessMeta,
  parseHarnessPreview,
  parseHarnessTools,
  parseInstructionFile,
  parseInstructionFiles,
  updateDisabledBlocks,
  updateDisabledTools,
  updateGroupOrder,
} from './harness-types';

const HARNESS_PROJECT_KEYS = ['projects'] as const;
const CONFLICT_PATTERN = /INSTRUCTION_FILE_CONFLICT/;

function isMetaRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

export interface HarnessControllerOptions {
  loadTools?: boolean;
  loadWorkflows?: boolean;
  loadAgents?: boolean;
  loadProjects?: boolean;
}

export type HarnessMutationOutcome<T = InstructionFile> = { ok: true; value?: T } | { ok: false; conflict: boolean };

export interface HarnessController {
  files: InstructionFile[];
  meta: HarnessMeta;
  tools: HarnessTool[];
  workflows: RecordValue[];
  agents: RecordValue[];
  projects: DesktopProjectSummary[];
  loading: boolean;
  loadingTools: boolean;
  loadingWorkflows: boolean;
  loadingAgents: boolean;
  loadingProjects: boolean;
  error: string;
  busy: boolean;
  fileFor(group: InstructionGroup, id: string): InstructionFile | undefined;
  filesFor(group: InstructionGroup): InstructionFile[];
  isBlockDisabled(group: string, id: string): boolean;
  toggleBlock(group: string, id: string, enabled: boolean): Promise<HarnessMeta | undefined>;
  setGroupBlocksEnabled(group: string, ids: readonly string[], enabled: boolean): Promise<HarnessMeta | undefined>;
  toggleTool(toolId: string, enabled: boolean): Promise<HarnessMeta | undefined>;
  setGroupToolsEnabled(toolIds: readonly string[], enabled: boolean): Promise<HarnessMeta | undefined>;
  saveGroupOrder(group: string, ids: readonly string[]): Promise<HarnessMeta | undefined>;
  saveInstruction(input: InstructionSaveInput): Promise<HarnessMutationOutcome<InstructionFile>>;
  resetInstruction(
    group: InstructionGroup,
    id: string,
    expectedRevision?: string
  ): Promise<HarnessMutationOutcome<InstructionFile>>;
  saveModelRule(draft: ModelRuleDraft): Promise<HarnessMutationOutcome<InstructionFile>>;
  deleteModelRule(id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>>;
  saveProjectInstruction(draft: ProjectInstructionDraft): Promise<HarnessMutationOutcome<InstructionFile>>;
  deleteProjectInstruction(id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>>;
  resetCategory(category: HarnessCategoryKey): Promise<HarnessResetCategoryResult | undefined>;
  fetchPreview(options?: HarnessPreviewOptions): Promise<HarnessPreviewResult | null>;
  reload(): Promise<void>;
}

/** Reads registered projects through `sidebar-reference-cache` (with `api.listProjects` fallback when no section store is bound). */
export async function readRegisteredProjects(api?: CapabilityApi): Promise<DesktopProjectSummary[]> {
  if (!api) return readSidebarReference('projects');
  adoptSidebarReferenceHost(api);
  if (api.sections) {
    await loadSidebarReferences(api, HARNESS_PROJECT_KEYS);
    return readSidebarReference('projects');
  }
  if (api.listProjects) {
    const listed = await api.listProjects();
    if (Array.isArray(listed)) {
      publishSidebarProjects(listed);
      return listed;
    }
  }
  return readSidebarReference('projects');
}

function sameList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function sameOrder(left: Readonly<Record<string, string[]>>, right: Readonly<Record<string, string[]>>): boolean {
  const leftKeys = Object.keys(left);
  const rightKeys = Object.keys(right);
  return leftKeys.length === rightKeys.length && leftKeys.every((key) => key in right && sameList(left[key], right[key]));
}

function sameMeta(left: HarnessMeta, right: HarnessMeta): boolean {
  return (
    sameList(left.disabledBlocks, right.disabledBlocks) &&
    sameList(left.disabledTools, right.disabledTools) &&
    sameOrder(left.order, right.order)
  );
}

function applyMetaToTools(tools: readonly HarnessTool[], meta: HarnessMeta): HarnessTool[] {
  return tools.map((tool) => ({
    ...tool,
    disabled: !tool.automatic && isToolDisabled(meta, tool.id),
  }));
}

function upsertFile(items: readonly InstructionFile[], next: InstructionFile): InstructionFile[] {
  const index = items.findIndex((item) => item.group === next.group && item.id === next.id);
  if (index < 0) return [...items, next];
  const copy = [...items];
  copy[index] = next;
  return copy;
}

function removeFile(items: readonly InstructionFile[], group: InstructionGroup, id: string): InstructionFile[] {
  return items.filter((item) => !(item.group === group && item.id === id));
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
export function useHarnessController(
  context: PanelContext,
  options: HarnessControllerOptions = {}
): HarnessController {
  const { api, data, pending, run, notice, refreshHarness, active } = context;
  const loadTools = options.loadTools === true;
  const loadWorkflows = options.loadWorkflows === true;
  const loadAgents = options.loadAgents === true;
  const loadProjects = options.loadProjects === true;
  const visible = active !== false;

  const filesError = text(record(data.instructionFiles).error);
  const metaError = text(record(data.harnessMeta).error);
  const metaReady = sectionLoaded(data, 'harnessMeta') && !metaError && isMetaRecord(data.harnessMeta);
  const source = useMemo(() => sectionSourceOf(api?.sections ? api : window.mixdogDesktop), [api]);

  const [files, setFiles] = useState<InstructionFile[]>(() =>
    !filesError && Array.isArray(data.instructionFiles) ? parseInstructionFiles(data.instructionFiles) : []
  );
  const [meta, setMeta] = useState<HarnessMeta>(() =>
    parseHarnessMeta(metaReady ? data.harnessMeta : null)
  );
  const [tools, setTools] = useState<HarnessTool[]>([]);
  const [workflows, setWorkflows] = useState<RecordValue[]>([]);
  const [agents, setAgents] = useState<RecordValue[]>([]);
  const [projects, setProjects] = useState<DesktopProjectSummary[]>(() =>
    loadProjects ? readSidebarReference('projects') : []
  );
  const [loadingTools, setLoadingTools] = useState(false);
  const [loadingWorkflows, setLoadingWorkflows] = useState(false);
  const [loadingAgents, setLoadingAgents] = useState(false);
  const [loadingProjects, setLoadingProjects] = useState(false);
  const [onDemandErrors, setOnDemandErrors] = useState({ tools: '', workflows: '', agents: '', projects: '' });

  const mountedRef = useRef(true);
  const metaRef = useRef(meta);
  const metaReadyRef = useRef(metaReady);
  metaReadyRef.current = metaReady;
  const metaSeqRef = useRef(0);
  const pendingMetaRef = useRef(0);
  const toolsSeqRef = useRef(0);
  const workflowsSeqRef = useRef(0);
  const agentsSeqRef = useRef(0);
  const projectsSeqRef = useRef(0);
  const toolsRef = useRef(tools);
  toolsRef.current = tools;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (filesError || !Array.isArray(data.instructionFiles)) return;
    setFiles(parseInstructionFiles(data.instructionFiles));
  }, [data.instructionFiles, filesError]);

  useEffect(() => {
    if (!metaReady || pendingMetaRef.current > 0) return;
    const parsed = parseHarnessMeta(data.harnessMeta);
    metaRef.current = parsed;
    setMeta(parsed);
    if (toolsRef.current.length > 0) {
      setTools((previous) => applyMetaToTools(previous, parsed));
    }
  }, [data.harnessMeta, metaReady]);

  const setSliceError = useCallback((slice: 'tools' | 'workflows' | 'agents' | 'projects', message: string) => {
    setOnDemandErrors((previous) => (previous[slice] === message ? previous : { ...previous, [slice]: message }));
  }, []);

  const fetchTools = useCallback(async () => {
    if (!api?.invokeCapability) return;
    const seq = ++toolsSeqRef.current;
    setLoadingTools(true);
    try {
      const result = await api.invokeCapability<unknown>({ capability: 'listHarnessTools', args: [] });
      if (!mountedRef.current || seq !== toolsSeqRef.current) return;
      const parsed = parseHarnessTools(result?.value);
      setTools(pendingMetaRef.current > 0 ? applyMetaToTools(parsed, metaRef.current) : parsed);
      setSliceError('tools', '');
    } catch (reason) {
      if (!mountedRef.current || seq !== toolsSeqRef.current) return;
      setSliceError('tools', errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === toolsSeqRef.current) setLoadingTools(false);
    }
  }, [api, setSliceError]);

  const fetchWorkflows = useCallback(async () => {
    const seq = ++workflowsSeqRef.current;
    setLoadingWorkflows(true);
    try {
      const result = await invokeOrHeld(api, { capability: 'listWorkflows', args: [] }, source);
      if (!mountedRef.current || seq !== workflowsSeqRef.current) return;
      if (result) setWorkflows(rows(result.value, 'workflows'));
      setSliceError('workflows', '');
    } catch (reason) {
      if (!mountedRef.current || seq !== workflowsSeqRef.current) return;
      setSliceError('workflows', errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === workflowsSeqRef.current) setLoadingWorkflows(false);
    }
  }, [api, setSliceError, source]);

  const fetchAgents = useCallback(async () => {
    const seq = ++agentsSeqRef.current;
    setLoadingAgents(true);
    try {
      const result = await invokeOrHeld(api, { capability: 'listAgents', args: [] }, source);
      if (!mountedRef.current || seq !== agentsSeqRef.current) return;
      if (result) setAgents(rows(result.value, 'agents'));
      setSliceError('agents', '');
    } catch (reason) {
      if (!mountedRef.current || seq !== agentsSeqRef.current) return;
      setSliceError('agents', errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === agentsSeqRef.current) setLoadingAgents(false);
    }
  }, [api, setSliceError, source]);

  // A setup announcement may arrive before the core pushes the updated lists.
  useEffect(() => {
    if (!visible || (!loadAgents && !loadWorkflows)) return;
    let active = true;
    const stops: (() => void)[] = [];
    void source.core().then((held) => {
      if (!active || !held) return;
      const store = source.store();
      if (!store) return;
      if (loadAgents) stops.push(store.subscribe('agents', fetchAgents));
      if (loadWorkflows) stops.push(store.subscribe('workflows', fetchWorkflows));
    }, () => {
      // The reads above surface the connection error.
    });
    return () => {
      active = false;
      for (const stop of stops) stop();
    };
  }, [fetchAgents, fetchWorkflows, loadAgents, loadWorkflows, source, visible]);

  const fetchProjects = useCallback(async () => {
    const seq = ++projectsSeqRef.current;
    setLoadingProjects(true);
    try {
      const listed = await readRegisteredProjects(api);
      if (!mountedRef.current || seq !== projectsSeqRef.current) return;
      setProjects(listed);
      setSliceError('projects', '');
    } catch (reason) {
      if (!mountedRef.current || seq !== projectsSeqRef.current) return;
      setSliceError('projects', errorMessage(reason));
    } finally {
      if (mountedRef.current && seq === projectsSeqRef.current) setLoadingProjects(false);
    }
  }, [api, setSliceError]);

  const reloadOnDemand = useCallback(async () => {
    const tasks: Promise<void>[] = [];
    if (loadTools) tasks.push(fetchTools());
    if (loadWorkflows) tasks.push(fetchWorkflows());
    if (loadAgents) tasks.push(fetchAgents());
    if (loadProjects) tasks.push(fetchProjects());
    if (tasks.length > 0) await Promise.all(tasks);
  }, [fetchAgents, fetchProjects, fetchTools, fetchWorkflows, loadAgents, loadProjects, loadTools, loadWorkflows]);

  useEffect(() => {
    if (!visible) return;
    void reloadOnDemand();
  }, [reloadOnDemand, visible]);

  useEffect(() => {
    if (!visible || (!loadTools && !loadWorkflows && !loadAgents && !loadProjects)) return undefined;
    return subscribeSetupChanges(() => {
      void reloadOnDemand();
    });
  }, [loadAgents, loadProjects, loadTools, loadWorkflows, reloadOnDemand, visible]);

  const reload = useCallback(async () => {
    await Promise.all([refreshHarness ? refreshHarness() : Promise.resolve(), reloadOnDemand()]);
  }, [refreshHarness, reloadOnDemand]);

  const patchMeta = useCallback(
    async (patch: HarnessMetaPatch): Promise<HarnessMeta | undefined> => {
      if (!metaReadyRef.current) return undefined;
      const previous = metaRef.current;
      const next: HarnessMeta = {
        disabledBlocks: patch.disabledBlocks !== undefined ? patch.disabledBlocks : previous.disabledBlocks,
        order: patch.order !== undefined ? patch.order : previous.order,
        disabledTools: patch.disabledTools !== undefined ? patch.disabledTools : previous.disabledTools,
      };
      if (sameMeta(previous, next)) return previous;

      const seq = ++metaSeqRef.current;
      pendingMetaRef.current += 1;
      metaRef.current = next;
      setMeta(next);
      if (patch.disabledTools !== undefined) {
        setTools((current) => applyMetaToTools(current, next));
      }

      try {
        const raw = await run<unknown>('saveHarnessMeta', [patch], 'harness-meta', false, false, 'throw');
        if (raw === undefined) {
          if (mountedRef.current && seq === metaSeqRef.current) {
            metaRef.current = previous;
            setMeta(previous);
            if (patch.disabledTools !== undefined) setTools((current) => applyMetaToTools(current, previous));
          }
          return undefined;
        }
        const saved = parseHarnessMeta(raw);
        if (mountedRef.current && seq === metaSeqRef.current) {
          metaRef.current = saved;
          setMeta(saved);
          if (patch.disabledTools !== undefined) setTools((current) => applyMetaToTools(current, saved));
          void refreshHarness?.();
        }
        return saved;
      } catch (reason) {
        showLocalizedErrorToast(reason, { scope: 'harness' });
        if (mountedRef.current && seq === metaSeqRef.current) {
          metaRef.current = previous;
          setMeta(previous);
          if (patch.disabledTools !== undefined) setTools((current) => applyMetaToTools(current, previous));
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

  const setGroupToolsEnabled = useCallback(
    (toolIds: readonly string[], enabled: boolean) => {
      const automaticIds = new Set(toolsRef.current.filter((tool) => tool.automatic).map((tool) => tool.id.toLowerCase()));
      const toggleable = toolIds.filter((id) => !automaticIds.has(id.trim().toLowerCase()));
      return patchMeta({ disabledTools: updateDisabledTools(metaRef.current.disabledTools, toggleable, enabled) });
    },
    [patchMeta]
  );

  const toggleTool = useCallback(
    (toolId: string, enabled: boolean) => setGroupToolsEnabled([toolId], enabled),
    [setGroupToolsEnabled]
  );

  const saveGroupOrder = useCallback(
    (group: string, ids: readonly string[]) => patchMeta({ order: updateGroupOrder(metaRef.current.order, group, ids) }),
    [patchMeta]
  );

  const handleInstructionError = useCallback(
    async (group: InstructionGroup, id: string, reason: unknown): Promise<HarnessMutationOutcome<never>> => {
      if (!CONFLICT_PATTERN.test(errorMessage(reason))) {
        showLocalizedErrorToast(reason, { scope: 'harness' });
        return { ok: false, conflict: false };
      }
      try {
        const raw = await run<unknown>('getInstructionFile', [group, id], 'instruction-reload', false, true, 'throw');
        const reloaded = parseInstructionFile(raw);
        if (mountedRef.current && reloaded) {
          setFiles((previous) => upsertFile(previous, reloaded));
        }
      } catch {
        // The file may have been removed elsewhere; `refreshHarness` reconciles the list below.
      }
      void refreshHarness?.();
      notice(t('This text was changed elsewhere. The latest version is loaded; apply your change again.'), 'warn');
      return { ok: false, conflict: true };
    },
    [notice, refreshHarness, run]
  );

  const saveInstruction = useCallback(
    async (input: InstructionSaveInput): Promise<HarnessMutationOutcome<InstructionFile>> => {
      try {
        const raw = await run<unknown>('saveInstructionFile', [input], 'instruction-write', false, false, 'throw');
        const saved = parseInstructionFile(raw);
        if (!saved) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => upsertFile(previous, saved));
        void refreshHarness?.();
        return { ok: true, value: saved };
      } catch (reason) {
        return handleInstructionError(input.group, input.id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const resetInstruction = useCallback(
    async (
      group: InstructionGroup,
      id: string,
      expectedRevision?: string
    ): Promise<HarnessMutationOutcome<InstructionFile>> => {
      const args = expectedRevision !== undefined ? [group, id, expectedRevision] : [group, id];
      try {
        const raw = await run<unknown>('resetInstructionFile', args, 'instruction-write', false, false, 'throw');
        const saved = parseInstructionFile(raw);
        if (!saved) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => upsertFile(previous, saved));
        void refreshHarness?.();
        return { ok: true, value: saved };
      } catch (reason) {
        return handleInstructionError(group, id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const saveModelRule = useCallback(
    async (draft: ModelRuleDraft): Promise<HarnessMutationOutcome<InstructionFile>> => {
      try {
        const raw = await run<unknown>('saveModelRule', [draft], 'instruction-write', false, false, 'throw');
        const saved = parseInstructionFile(raw);
        if (!saved) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => upsertFile(previous, saved));
        void refreshHarness?.();
        return { ok: true, value: saved };
      } catch (reason) {
        return handleInstructionError('model', draft.id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const deleteModelRule = useCallback(
    async (id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>> => {
      const args = expectedRevision !== undefined ? [id, expectedRevision] : [id];
      try {
        const raw = await run<unknown>('deleteModelRule', args, 'instruction-write', false, false, 'throw');
        if (raw === undefined) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => removeFile(previous, 'model', id));
        void refreshHarness?.();
        return { ok: true };
      } catch (reason) {
        return handleInstructionError('model', id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const saveProjectInstruction = useCallback(
    async (draft: ProjectInstructionDraft): Promise<HarnessMutationOutcome<InstructionFile>> => {
      try {
        const raw = await run<unknown>('saveProjectInstruction', [draft], 'instruction-write', false, false, 'throw');
        const saved = parseInstructionFile(raw);
        if (!saved) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => upsertFile(previous, saved));
        void refreshHarness?.();
        return { ok: true, value: saved };
      } catch (reason) {
        return handleInstructionError('project', draft.id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const deleteProjectInstruction = useCallback(
    async (id: string, expectedRevision?: string): Promise<HarnessMutationOutcome<void>> => {
      const args = expectedRevision !== undefined ? [id, expectedRevision] : [id];
      try {
        const raw = await run<unknown>('deleteProjectInstruction', args, 'instruction-write', false, false, 'throw');
        if (raw === undefined) return { ok: false, conflict: false };
        if (id === COMMON_PROJECT_INSTRUCTION_ID) {
          // Deleting `common` clears its body while keeping the reserved entry listed.
          const cleared = parseInstructionFile(
            await run<unknown>('getInstructionFile', ['project', id], 'instruction-reload', false, true).catch(
              () => undefined
            )
          );
          if (mountedRef.current && cleared) setFiles((previous) => upsertFile(previous, cleared));
        } else if (mountedRef.current) {
          setFiles((previous) => removeFile(previous, 'project', id));
        }
        void refreshHarness?.();
        return { ok: true };
      } catch (reason) {
        return handleInstructionError('project', id, reason);
      }
    },
    [handleInstructionError, refreshHarness, run]
  );

  const resetCategory = useCallback(
    async (category: HarnessCategoryKey): Promise<HarnessResetCategoryResult | undefined> => {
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
      }
    },
    [reload, run]
  );

  const fetchPreview = useCallback(
    async (previewOptions?: HarnessPreviewOptions): Promise<HarnessPreviewResult | null> => {
      const cleaned = cleanPreviewOptions(previewOptions);
      const raw = await run<unknown>('previewHarness', cleaned ? [cleaned] : [], 'harness-preview', false, true, 'throw');
      return raw === undefined ? null : parseHarnessPreview(raw);
    },
    [run]
  );

  const fileFor = useCallback(
    (group: InstructionGroup, id: string) => files.find((item) => item.group === group && item.id === id),
    [files]
  );

  const filesFor = useCallback((group: InstructionGroup) => files.filter((item) => item.group === group), [files]);

  const isBlockDisabled = useCallback(
    (group: string, id: string) => isBlockDisabledInMeta(meta, group, id),
    [meta]
  );

  const loading =
    pending === 'settings-hydrating' ||
    (!sectionLoaded(data, 'instructionFiles') && !filesError) ||
    (!sectionLoaded(data, 'harnessMeta') && !metaError);
  const error =
    filesError ||
    metaError ||
    onDemandErrors.tools ||
    onDemandErrors.workflows ||
    onDemandErrors.agents ||
    onDemandErrors.projects;
  const busy = Boolean(pending);

  return useMemo<HarnessController>(
    () => ({
      files,
      meta,
      tools,
      workflows,
      agents,
      projects,
      loading,
      loadingTools,
      loadingWorkflows,
      loadingAgents,
      loadingProjects,
      error,
      busy,
      fileFor,
      filesFor,
      isBlockDisabled,
      toggleBlock,
      setGroupBlocksEnabled,
      toggleTool,
      setGroupToolsEnabled,
      saveGroupOrder,
      saveInstruction,
      resetInstruction,
      saveModelRule,
      deleteModelRule,
      saveProjectInstruction,
      deleteProjectInstruction,
      resetCategory,
      fetchPreview,
      reload,
    }),
    [
      agents,
      busy,
      deleteModelRule,
      deleteProjectInstruction,
      error,
      fetchPreview,
      fileFor,
      files,
      filesFor,
      isBlockDisabled,
      loading,
      loadingAgents,
      loadingProjects,
      loadingTools,
      loadingWorkflows,
      meta,
      projects,
      reload,
      resetCategory,
      resetInstruction,
      saveGroupOrder,
      saveInstruction,
      saveModelRule,
      saveProjectInstruction,
      setGroupBlocksEnabled,
      setGroupToolsEnabled,
      toggleBlock,
      toggleTool,
      tools,
      workflows,
    ]
  );
}
