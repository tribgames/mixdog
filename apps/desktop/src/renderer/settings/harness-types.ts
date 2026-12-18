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

export const COMMON_PROJECT_INSTRUCTION_ID = 'common';

const AUTOMATIC_BRIDGE_TOOLS: ReadonlySet<string> = new Set(['load_tool', 'call_tool']);
const INSTRUCTION_GROUP_SET: ReadonlySet<string> = new Set(INSTRUCTION_GROUPS);
const TOOL_GROUP_SET: ReadonlySet<string> = new Set(HARNESS_TOOL_GROUPS);
const PREVIEW_ROLE_SET: ReadonlySet<string> = new Set(HARNESS_PREVIEW_ROLES);
const PREVIEW_TIER_SET: ReadonlySet<string> = new Set(HARNESS_PREVIEW_TIERS);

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
  problem?: string;
  path?: string;
  revision: string;
}

export interface HarnessMeta {
  disabledBlocks: string[];
  order: Record<string, string[]>;
  disabledTools: string[];
}

export interface HarnessMetaPatch {
  disabledBlocks?: string[];
  order?: Record<string, string[]>;
  disabledTools?: string[];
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

export interface ProjectInstructionDraft {
  id: string;
  label?: string;
  projectPath?: string;
  body: string;
  expectedRevision?: string;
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

export function isToolDisabled(meta: HarnessMeta, toolId: string): boolean {
  const target = toolId.trim().toLowerCase();
  if (!target || AUTOMATIC_BRIDGE_TOOLS.has(target)) return false;
  return meta.disabledTools.some((entry) => entry.toLowerCase() === target);
}

export function parseHarnessMeta(value: unknown): HarnessMeta {
  const source = asObject(value);
  if (!source) return { disabledBlocks: [], order: {}, disabledTools: [] };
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
  return {
    disabledBlocks: dedupStrings(source.disabledBlocks),
    order,
    disabledTools: dedupStrings(source.disabledTools).filter((name) => !isAutomaticBridgeTool(name)),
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
      typeof source.group === 'string' && TOOL_GROUP_SET.has(source.group) ? (source.group as HarnessToolGroup) : 'other';
    out.push({
      id,
      group,
      automatic,
      disabled: !automatic && source.disabled === true,
      featureBlocked: !automatic && source.featureBlocked === true,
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
