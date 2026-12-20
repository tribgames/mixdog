export const HARNESS_CATEGORY_KEYS = ['system', 'model', 'tools', 'style', 'mode', 'flow', 'roles'] as const;
export type HarnessCategoryKey = (typeof HARNESS_CATEGORY_KEYS)[number];

export const INSTRUCTION_GROUPS = ['delegation', 'outputStyle', 'shared', 'role', 'model', 'project'] as const;
export type InstructionGroup = (typeof INSTRUCTION_GROUPS)[number];

export const HARNESS_TOOL_GROUPS = ['files', 'execution', 'agents', 'extensions', 'mcp', 'bridge', 'other'] as const;
export type HarnessToolGroup = (typeof HARNESS_TOOL_GROUPS)[number];

export const HARNESS_PREVIEW_ROLES = ['lead', 'bot', 'mixy', 'agent', 'explorer'] as const;
export type HarnessPreviewRole = (typeof HARNESS_PREVIEW_ROLES)[number];

export const HARNESS_MODEL_RULE_ROLES = ['lead', 'mixy', 'bot', 'agent'] as const;
export type HarnessModelRuleRole = (typeof HARNESS_MODEL_RULE_ROLES)[number];

export const HARNESS_PREVIEW_TIERS = ['base', 'stable', 'core', 'request-end'] as const;
export type HarnessPreviewTier = (typeof HARNESS_PREVIEW_TIERS)[number];

export const HARNESS_TOOL_CLASSES = ['lead', 'bot', 'agent', 'readonlyAgent'] as const;
export type HarnessToolClass = (typeof HARNESS_TOOL_CLASSES)[number];
/** Per-class tool lists; a class without a key uses `HarnessMeta.disabledTools`. */
export type HarnessClassDisabledTools = Partial<Record<HarnessToolClass, string[]>>;
const HARNESS_TOOL_LOADINGS = ['eager', 'deferred'] as const;
export type HarnessToolLoading = (typeof HARNESS_TOOL_LOADINGS)[number];
/** Per-class loading overrides; only entries that differ from the tool's `defaultLoading` are kept. */
export type HarnessClassToolLoading = Partial<Record<HarnessToolClass, Record<string, HarnessToolLoading>>>;

const AUTOMATIC_BRIDGE_TOOLS: ReadonlySet<string> = new Set(['load_tool', 'call_tool']);
const INSTRUCTION_GROUP_SET: ReadonlySet<string> = new Set(INSTRUCTION_GROUPS);
const TOOL_GROUP_SET: ReadonlySet<string> = new Set(HARNESS_TOOL_GROUPS);
const PREVIEW_ROLE_SET: ReadonlySet<string> = new Set(HARNESS_PREVIEW_ROLES);
const TOOL_CLASS_SET: ReadonlySet<string> = new Set(HARNESS_TOOL_CLASSES);
const PREVIEW_TIER_SET: ReadonlySet<string> = new Set(HARNESS_PREVIEW_TIERS);
const TOOL_LOADING_SET: ReadonlySet<string> = new Set(HARNESS_TOOL_LOADINGS);

export interface InstructionFile {
  group: InstructionGroup;
  id: string;
  label: string;
  body: string;
  defaultBody: string;
  userOverride: boolean;
  modified: boolean;
  shipped?: boolean;
  custom?: boolean;
  provider?: string[];
  model?: string[];
  language?: string[];
  role?: string[];
  tools?: string[];
  /** A shared rule's `for` frontmatter: the sessions it is written for (`bots`). */
  audience?: string[];
  problem?: string;
  path?: string;
  revision: string;
}

export interface HarnessMeta {
  disabledBlocks: string[];
  order: Record<string, string[]>;
  disabledTools: string[];
  classDisabledTools: HarnessClassDisabledTools;
  classToolLoading?: HarnessClassToolLoading;
}

export interface HarnessMetaPatch {
  disabledBlocks?: string[];
  order?: Record<string, string[]>;
  classDisabledTools?: HarnessClassDisabledTools;
  classToolLoading?: HarnessClassToolLoading;
}

export interface HarnessResetCategoryResult {
  category: HarnessCategoryKey;
  removed: string[];
  meta: HarnessMeta;
}

export interface HarnessTool {
  id: string;
  group: HarnessToolGroup;
  automatic: boolean;
  disabled: boolean;
  featureBlocked: boolean;
  /** Classes where the tool is fixed off in code. */
  classLocked?: HarnessToolClass[];
  defaultLoading?: Partial<Record<HarnessToolClass, HarnessToolLoading>>;
}

export interface HarnessPreviewOptions {
  role?: HarnessPreviewRole;
  provider?: string;
  model?: string;
  projectId?: string;
}

export interface HarnessPreviewSection {
  id: string;
  group: string;
  label: string;
  tier: HarnessPreviewTier;
  content: string;
  chars: number;
}

export interface HarnessPreviewBlocks {
  base: string;
  stable: string;
  core: string;
  requestEnd: string;
}

export interface HarnessTailReminder {
  id: string;
  label: string;
  text: string;
}

export interface HarnessPreviewTool {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
}

export interface HarnessPreviewTools {
  immediate: HarnessPreviewTool[];
  deferred: HarnessPreviewTool[];
}

export interface HarnessPreviewResult {
  role: HarnessPreviewRole;
  provider: string;
  model: string;
  projectId: string | null;
  text: string;
  totalChars: number;
  blocks: HarnessPreviewBlocks;
  sections: HarnessPreviewSection[];
  tailReminders: HarnessTailReminder[];
  tools: HarnessPreviewTools;
}

export interface InstructionSaveInput {
  group: InstructionGroup;
  id: string;
  body: string;
  expectedRevision?: string;
}

export interface ModelRuleDraft {
  id: string;
  label?: string;
  provider?: string[];
  model?: string[];
  language?: string[];
  role?: string[];
  body: string;
  expectedRevision?: string;
}

/** `saveSystemRule` params: no `id` creates a custom rule at the end of the order. */
export interface SystemRuleDraft {
  id?: string;
  label: string;
  body: string;
  expectedRevision?: string;
}

/** `previewModelRuleMatches` params; an empty list matches any value. */
export interface ModelRuleTarget {
  provider: string[];
  model: string[];
  role: string[];
  language: string[];
}

export interface ModelRuleRoute {
  role: string;
  /** The agent or bot serving the route; empty for the Lead's. */
  agentId: string;
  name: string;
  fallback: boolean;
  provider: string;
  model: string;
  /** The query names languages and this route's response language is not known. */
  languageUnknown: boolean;
}

export interface ModelRulePreview {
  routes: ModelRuleRoute[];
  count: number;
  staleProviders: string[];
  staleModels: string[];
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function dedupStrings(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const entry of value) {
    if (typeof entry !== 'string') continue;
    const trimmed = entry.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

function optionalStringList(value: unknown): string[] | undefined {
  return Array.isArray(value) ? dedupStrings(value) : undefined;
}

export function parseModelRulePreview(value: unknown): ModelRulePreview | null {
  const source = asObject(value);
  if (!source) return null;
  const routes: ModelRuleRoute[] = [];
  for (const entry of Array.isArray(source.routes) ? source.routes : []) {
    const route = asObject(entry);
    if (!route) continue;
    const text = (key: string) => (typeof route[key] === 'string' ? (route[key] as string) : '');
    routes.push({
      role: text('role'),
      agentId: text('agentId'),
      name: text('name'),
      fallback: route.fallback === true,
      provider: text('provider'),
      model: text('model'),
      languageUnknown: route.languageUnknown === true,
    });
  }
  return {
    routes,
    count: typeof source.count === 'number' ? source.count : routes.length,
    staleProviders: dedupStrings(source.staleProviders),
    staleModels: dedupStrings(source.staleModels),
  };
}

export function isAutomaticBridgeTool(name: string): boolean {
  return AUTOMATIC_BRIDGE_TOOLS.has(name.trim().toLowerCase());
}

/** Canonical identifier stored in `HarnessMeta.disabledBlocks`: `<group>/<id>`. */
export function blockKey(group: string, id: string): string {
  return `${group}/${id}`;
}

export function isBlockDisabled(meta: HarnessMeta, group: string, id: string): boolean {
  return meta.disabledBlocks.includes(blockKey(group, id));
}

function listHasTool(list: readonly string[], toolId: string): boolean {
  const target = toolId.trim().toLowerCase();
  if (!target || AUTOMATIC_BRIDGE_TOOLS.has(target)) return false;
  return list.some((entry) => entry.toLowerCase() === target);
}

export function isToolDisabled(meta: HarnessMeta, toolId: string): boolean {
  return listHasTool(meta.disabledTools, toolId);
}

export function classDisabledToolList(meta: HarnessMeta, toolClass: HarnessToolClass): string[] {
  return meta.classDisabledTools[toolClass] ?? meta.disabledTools;
}

export function isToolDisabledForClass(meta: HarnessMeta, toolClass: HarnessToolClass, toolId: string): boolean {
  return listHasTool(classDisabledToolList(meta, toolClass), toolId);
}

function sameToolSet(left: readonly string[], right: readonly string[]): boolean {
  const leftSet = new Set(left.map((name) => name.toLowerCase()));
  const rightSet = new Set(right.map((name) => name.toLowerCase()));
  return leftSet.size === rightSet.size && [...leftSet].every((name) => rightSet.has(name));
}

/** Writes only `toolClass`, starting from `disabledTools` when the class has no list yet; a list that
 *  matches `disabledTools` again drops the key. */
export function updateClassDisabledTools(
  meta: HarnessMeta,
  toolClass: HarnessToolClass,
  toolIds: readonly string[],
  enabled: boolean
): HarnessClassDisabledTools {
  const next = updateDisabledTools(classDisabledToolList(meta, toolClass), toolIds, enabled);
  if (sameToolSet(next, meta.disabledTools)) return removeClassDisabledTools(meta.classDisabledTools, toolClass);
  return { ...meta.classDisabledTools, [toolClass]: next };
}

export function removeClassDisabledTools(
  classLists: HarnessClassDisabledTools,
  toolClass: HarnessToolClass
): HarnessClassDisabledTools {
  const next = { ...classLists };
  delete next[toolClass];
  return next;
}

function toolNameList(value: unknown): string[] {
  return dedupStrings(value).filter((name) => !isAutomaticBridgeTool(name));
}

function parseClassDisabledTools(value: unknown): HarnessClassDisabledTools {
  const source = asObject(value);
  const out: HarnessClassDisabledTools = {};
  if (!source) return out;
  for (const toolClass of HARNESS_TOOL_CLASSES) {
    if (Array.isArray(source[toolClass])) out[toolClass] = toolNameList(source[toolClass]);
  }
  return out;
}

function isToolLoading(value: unknown): value is HarnessToolLoading {
  return typeof value === 'string' && TOOL_LOADING_SET.has(value);
}

function parseClassToolLoading(value: unknown): HarnessClassToolLoading {
  const source = asObject(value);
  const out: HarnessClassToolLoading = {};
  if (!source) return out;
  for (const toolClass of HARNESS_TOOL_CLASSES) {
    const entries = asObject(source[toolClass]);
    if (!entries) continue;
    const loading: Record<string, HarnessToolLoading> = {};
    for (const [rawName, mode] of Object.entries(entries)) {
      const name = rawName.trim();
      if (name && !isAutomaticBridgeTool(name) && isToolLoading(mode)) loading[name] = mode;
    }
    if (Object.keys(loading).length > 0) out[toolClass] = loading;
  }
  return out;
}

/** No value when the tool is automatic, fixed off for the class, or listed without a default for it. */
export function defaultToolLoading(tool: HarnessTool, toolClass: HarnessToolClass): HarnessToolLoading | undefined {
  if (tool.automatic || tool.classLocked?.includes(toolClass)) return undefined;
  return tool.defaultLoading?.[toolClass];
}

/** The override or the class default; no value when the tool has no default for the class (not movable). */
export function effectiveToolLoading(
  meta: HarnessMeta,
  tool: HarnessTool,
  toolClass: HarnessToolClass
): HarnessToolLoading | undefined {
  const fallback = defaultToolLoading(tool, toolClass);
  return fallback && (meta.classToolLoading?.[toolClass]?.[tool.id] ?? fallback);
}

/** Sets one tool's loading for `toolClass`; a choice equal to the default drops the override. */
export function updateClassToolLoading(
  meta: HarnessMeta,
  tool: HarnessTool,
  toolClass: HarnessToolClass,
  loading: HarnessToolLoading
): HarnessClassToolLoading {
  const classMap = { ...meta.classToolLoading?.[toolClass] };
  if (loading === defaultToolLoading(tool, toolClass)) delete classMap[tool.id];
  else classMap[tool.id] = loading;
  const next = { ...meta.classToolLoading };
  if (Object.keys(classMap).length > 0) next[toolClass] = classMap;
  else delete next[toolClass];
  return next;
}

export function removeClassToolLoading(
  loading: HarnessClassToolLoading | undefined,
  toolClass: HarnessToolClass
): HarnessClassToolLoading {
  const next = { ...loading };
  delete next[toolClass];
  return next;
}

/** Whether `toolClass` (or any class) holds an override for a listed tool it can move; keys naming no listed tool
 *  are ignored. */
export function hasClassToolLoading(
  meta: HarnessMeta,
  tools: readonly HarnessTool[],
  toolClass?: HarnessToolClass
): boolean {
  return (toolClass ? [toolClass] : HARNESS_TOOL_CLASSES).some((cls) => {
    const overrides = meta.classToolLoading?.[cls];
    return Boolean(
      overrides && tools.some((tool) => overrides[tool.id] !== undefined && defaultToolLoading(tool, cls) !== undefined)
    );
  });
}

export function parseHarnessMeta(value: unknown): HarnessMeta {
  const source = asObject(value);
  if (!source) return { disabledBlocks: [], order: {}, disabledTools: [], classDisabledTools: {} };
  const order: Record<string, string[]> = {};
  const rawOrder = asObject(source.order);
  if (rawOrder) {
    for (const [rawGroup, rawIds] of Object.entries(rawOrder)) {
      const group = rawGroup.trim();
      if (!group) continue;
      const ids = dedupStrings(rawIds);
      if (ids.length > 0) order[group] = ids;
    }
  }
  const classToolLoading = parseClassToolLoading(source.classToolLoading);
  return {
    disabledBlocks: dedupStrings(source.disabledBlocks),
    order,
    disabledTools: toolNameList(source.disabledTools),
    classDisabledTools: parseClassDisabledTools(source.classDisabledTools),
    ...(Object.keys(classToolLoading).length > 0 ? { classToolLoading } : {}),
  };
}

export function parseInstructionFile(value: unknown): InstructionFile | undefined {
  const source = asObject(value);
  if (!source) return undefined;
  if (typeof source.group !== 'string' || !INSTRUCTION_GROUP_SET.has(source.group)) return undefined;
  if (typeof source.id !== 'string' || !source.id.trim()) return undefined;
  const provider = optionalStringList(source.provider);
  const model = optionalStringList(source.model);
  const language = optionalStringList(source.language);
  const role = optionalStringList(source.role);
  const tools = optionalStringList(source.tools);
  const audience = optionalStringList(source.for);
  return {
    group: source.group as InstructionGroup,
    id: source.id,
    label: typeof source.label === 'string' && source.label ? source.label : source.id,
    body: typeof source.body === 'string' ? source.body : '',
    defaultBody: typeof source.defaultBody === 'string' ? source.defaultBody : '',
    userOverride: source.userOverride === true,
    modified: source.modified === true,
    ...(typeof source.shipped === 'boolean' ? { shipped: source.shipped } : {}),
    ...(typeof source.custom === 'boolean' ? { custom: source.custom } : {}),
    ...(provider ? { provider } : {}),
    ...(model ? { model } : {}),
    ...(language ? { language } : {}),
    ...(role ? { role } : {}),
    ...(tools?.length ? { tools } : {}),
    ...(audience?.length ? { audience } : {}),
    ...(typeof source.problem === 'string' && source.problem ? { problem: source.problem } : {}),
    ...(typeof source.path === 'string' && source.path ? { path: source.path } : {}),
    revision: typeof source.revision === 'string' ? source.revision : '',
  };
}

export function parseInstructionFiles(value: unknown): InstructionFile[] {
  if (!Array.isArray(value)) return [];
  const out: InstructionFile[] = [];
  for (const entry of value) {
    const parsed = parseInstructionFile(entry);
    if (parsed) out.push(parsed);
  }
  return out;
}

export function parseHarnessTools(value: unknown): HarnessTool[] {
  if (!Array.isArray(value)) return [];
  const out: HarnessTool[] = [];
  for (const entry of value) {
    const source = asObject(entry);
    if (!source || typeof source.id !== 'string' || !source.id.trim()) continue;
    const id = source.id.trim();
    const automatic = source.automatic === true || isAutomaticBridgeTool(id);
    const group: HarnessToolGroup =
      typeof source.group === 'string' && TOOL_GROUP_SET.has(source.group)
        ? (source.group as HarnessToolGroup)
        : 'other';
    const classLocked = automatic
      ? []
      : dedupStrings(source.classLocked).filter((entry): entry is HarnessToolClass => TOOL_CLASS_SET.has(entry));
    const rawLoading = automatic ? null : asObject(source.defaultLoading);
    const defaultLoading: Partial<Record<HarnessToolClass, HarnessToolLoading>> = {};
    for (const toolClass of HARNESS_TOOL_CLASSES) {
      const mode = rawLoading?.[toolClass];
      if (isToolLoading(mode)) defaultLoading[toolClass] = mode;
    }
    out.push({
      id,
      group,
      automatic,
      disabled: !automatic && source.disabled === true,
      featureBlocked: !automatic && source.featureBlocked === true,
      ...(classLocked.length > 0 ? { classLocked } : {}),
      ...(Object.keys(defaultLoading).length > 0 ? { defaultLoading } : {}),
    });
  }
  return out;
}

export function parseHarnessPreview(value: unknown): HarnessPreviewResult | null {
  const source = asObject(value);
  if (!source) return null;
  const role: HarnessPreviewRole =
    typeof source.role === 'string' && PREVIEW_ROLE_SET.has(source.role) ? (source.role as HarnessPreviewRole) : 'lead';
  const rawBlocks = asObject(source.blocks);
  const blocks: HarnessPreviewBlocks = {
    base: typeof rawBlocks?.base === 'string' ? rawBlocks.base : '',
    stable: typeof rawBlocks?.stable === 'string' ? rawBlocks.stable : '',
    core: typeof rawBlocks?.core === 'string' ? rawBlocks.core : '',
    requestEnd: typeof rawBlocks?.requestEnd === 'string' ? rawBlocks.requestEnd : '',
  };
  const sections: HarnessPreviewSection[] = [];
  if (Array.isArray(source.sections)) {
    for (const entry of source.sections) {
      const item = asObject(entry);
      if (!item || typeof item.content !== 'string' || !item.content) continue;
      const tier: HarnessPreviewTier =
        typeof item.tier === 'string' && PREVIEW_TIER_SET.has(item.tier) ? (item.tier as HarnessPreviewTier) : 'core';
      sections.push({
        id: typeof item.id === 'string' ? item.id : '',
        group: typeof item.group === 'string' ? item.group : '',
        label: typeof item.label === 'string' ? item.label : '',
        tier,
        content: item.content,
        chars: typeof item.chars === 'number' && Number.isFinite(item.chars) ? item.chars : item.content.length,
      });
    }
  }
  const tailReminders: HarnessTailReminder[] = [];
  if (Array.isArray(source.tailReminders)) {
    for (const entry of source.tailReminders) {
      const item = asObject(entry);
      if (!item || typeof item.text !== 'string' || !item.text) continue;
      tailReminders.push({
        id: typeof item.id === 'string' ? item.id : '',
        label: typeof item.label === 'string' ? item.label : '',
        text: item.text,
      });
    }
  }
  const rawTools = asObject(source.tools);
  const parseToolList = (list: unknown, seen: Set<string>): HarnessPreviewTool[] => {
    if (!Array.isArray(list)) return [];
    const out: HarnessPreviewTool[] = [];
    for (const entry of list) {
      const item = asObject(entry);
      if (!item || typeof item.name !== 'string') continue;
      const name = item.name.trim();
      if (!name || seen.has(name)) continue;
      seen.add(name);
      out.push({
        name,
        description: typeof item.description === 'string' ? item.description : '',
        inputSchema: asObject(item.inputSchema) ?? { type: 'object', properties: {} },
      });
    }
    return out;
  };
  const seenTools = new Set<string>();
  const tools: HarnessPreviewTools = {
    immediate: parseToolList(rawTools?.immediate, seenTools),
    deferred: parseToolList(rawTools?.deferred, seenTools),
  };
  const text = typeof source.text === 'string' ? source.text : '';
  const totalChars =
    typeof source.totalChars === 'number' && Number.isFinite(source.totalChars) ? source.totalChars : text.length;
  return {
    role,
    provider: typeof source.provider === 'string' ? source.provider : '',
    model: typeof source.model === 'string' ? source.model : '',
    projectId: typeof source.projectId === 'string' && source.projectId ? source.projectId : null,
    text,
    totalChars,
    blocks,
    sections,
    tailReminders,
    tools,
  };
}

/** Places items listed in `order` first (ignoring unknown or duplicate ids),
 *  followed by remaining items in their existing order. */
export function applyBlockOrder<T>(
  items: readonly T[],
  order: readonly string[] | undefined,
  idOf: (item: T) => string
): T[] {
  if (!order?.length) return [...items];
  const remaining: Array<T | undefined> = [...items];
  const ordered: T[] = [];
  for (const wanted of order) {
    const index = remaining.findIndex((item) => item !== undefined && idOf(item) === wanted);
    if (index >= 0) {
      ordered.push(remaining[index] as T);
      remaining[index] = undefined;
    }
  }
  for (const item of remaining) {
    if (item !== undefined) ordered.push(item);
  }
  return ordered;
}

export function updateDisabledBlocks(
  disabledBlocks: readonly string[],
  keys: readonly string[],
  enabled: boolean
): string[] {
  const targets = new Set(dedupStrings(keys));
  if (targets.size === 0) return dedupStrings(disabledBlocks);
  const current = dedupStrings(disabledBlocks);
  if (enabled) return current.filter((entry) => !targets.has(entry));
  const next = [...current];
  for (const key of targets) {
    if (!next.includes(key)) next.push(key);
  }
  return next;
}

export function updateDisabledTools(
  disabledTools: readonly string[],
  toolIds: readonly string[],
  enabled: boolean
): string[] {
  const targets = dedupStrings(toolIds).filter((name) => !isAutomaticBridgeTool(name));
  const current = dedupStrings(disabledTools).filter((name) => !isAutomaticBridgeTool(name));
  if (targets.length === 0) return current;
  const targetLower = new Set(targets.map((name) => name.toLowerCase()));
  if (enabled) return current.filter((entry) => !targetLower.has(entry.toLowerCase()));
  const next = [...current];
  const seenLower = new Set(next.map((entry) => entry.toLowerCase()));
  for (const name of targets) {
    const lower = name.toLowerCase();
    if (!seenLower.has(lower)) {
      seenLower.add(lower);
      next.push(name);
    }
  }
  return next;
}

export function updateGroupOrder(
  order: Readonly<Record<string, string[]>>,
  group: string,
  ids: readonly string[]
): Record<string, string[]> {
  const key = group.trim();
  const next: Record<string, string[]> = {};
  for (const [entryGroup, entryIds] of Object.entries(order)) {
    const trimmed = entryGroup.trim();
    if (!trimmed || trimmed === key) continue;
    const cleaned = dedupStrings(entryIds);
    if (cleaned.length > 0) next[trimmed] = cleaned;
  }
  const cleanedIds = key ? dedupStrings(ids) : [];
  if (key && cleanedIds.length > 0) next[key] = cleanedIds;
  return next;
}

/** Converts an arbitrary project name into the lowercase slug format `previewHarness` accepts. */
export function toHarnessSlug(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9.-]+/g, '-')
    .replace(/\.{2,}/g, '.')
    .replace(/^[^a-z0-9]+|[.-]+$/g, '')
    .slice(0, 128)
    .replace(/[.-]+$/g, '');
}
