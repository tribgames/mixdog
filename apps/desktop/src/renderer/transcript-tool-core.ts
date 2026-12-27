import type { TranscriptItem } from './desktop-types';
import type { PatchSectionDigest } from './renderer-logic.mjs';
import { t, uiFormatLocale } from './i18n';
import { asRecord } from './text-format';
import { textIdentity } from '../shared/tool-output-revision';
import {
  boundedTextOf,
  carriedOutputFacts,
  desktopToolActivityModeledName,
  desktopToolDisplayIdentity,
  REMOTE_OUTPUT_FACTS_FIELD,
  toolItemDone,
  toolOutputBasicsOf,
  type ToolHeaderFailure,
  type ToolOutputBasics,
} from '../shared/tool-output-facts';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { aggregateToolCategoryEntry, classifyToolCategory, formatToolSurface, toolLoadingTargets } from '../../../../packages/protocol-client/src/rows/tool-surface.mjs';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { parseMcpToolName, titleCaseMcpServer } from '../../../../packages/protocol-client/src/rows/tool-primitives.mjs';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { agentCallTitle, deriveToolOutcomeTone, namedTask } from '../../../../packages/protocol-client/src/rows/tool-card-model.mjs';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { cancelledCallWasStopped, toolResultControlStatus } from '../../../../packages/protocol-client/src/rows/tool-status.mjs';
import { reportedToolName } from '../../../../packages/protocol-client/src/rows/index.mjs';

export {
  boundedTextOf,
  carriedOutputFacts,
  desktopToolActivityModeledName,
  desktopToolDisplayIdentity,
  REMOTE_OUTPUT_FACTS_FIELD,
  toolItemDone,
  toolOutputBasicsOf,
  type ToolHeaderFailure,
  type ToolOutputBasics,
};

/** The output facts of `toolOutputFacts` that tone and summary read: from the
 *  row's own output, with the whole output's where a phone's cut copy carries them. */
function toolOutputBasics(item: TranscriptItem): ToolOutputBasics {
  return { ...toolOutputBasicsOf(item), ...(carriedOutputFacts(item) as Partial<ToolOutputBasics> | null) };
}

/** The diff a phone's copy of a call carries instead of its text: one digest
 *  per file section, computed by the host with `patchSectionDigests`
 *  (`remote-transcript.ts`). Null on a row that holds its diff, or has none. */
export interface UiDiffSummary {
  sections: PatchSectionDigest[];
}
export function uiDiffDigest(item: TranscriptItem): UiDiffSummary | null {
  const digest = item.uiDiffSummary as Partial<UiDiffSummary> | null | undefined;
  return digest && typeof digest === 'object' && Array.isArray(digest.sections) ? (digest as UiDiffSummary) : null;
}

/** What a fetched full output or diff is bound to: the parts of a row that
 *  change when its output or diff does. A text fetched for one revision is
 *  never shown for another. */
export function toolRowRevision(item: TranscriptItem): string {
  const digest = uiDiffDigest(item);
  const signature = digest
    ? digest.sections
        .map(
          (section) =>
            `${section.names.join('>')}:${section.counts.additions}/${section.counts.deletions}:${section.statuses.join('')}`
        )
        .join(';')
    : '';
  // A cut row names its whole output's revision (the host computed it over the uncut text): what the phone's copy leaves out cannot
  // tell two revisions apart, and a read kept for one must not be shown for another.
  const whole = typeof item.remoteOutputRevision === 'string' ? item.remoteOutputRevision : null;
  return [
    item.remoteOutputTruncated ?? 0,
    item.completedAt ?? '',
    item.count ?? '',
    ...(whole === null
      ? [textIdentity(item.result), textIdentity(item.rawResult), textIdentity(item.uiDiff)]
      : [whole]),
    signature,
  ].join('|');
}

/** The call changed something: it holds a diff, or (on a phone) the digest of one. */
export function toolItemHasDiff(item: TranscriptItem): boolean {
  return (typeof item.uiDiff === 'string' && Boolean(item.uiDiff.trim())) || uiDiffDigest(item) !== null;
}

export type ToolCallTone = 'error' | 'warning' | 'neutral';

/** How one call ended, the one answer its row and its group both read. */
export interface ToolCallOutcome {
  state: 'running' | 'done' | 'failed' | 'stopped' | 'unknown';
  tone: ToolCallTone;
}

export const COMMAND_TOOLS = /^(?:shell|bash|bash_session|shell_command|job_wait)$/;

/** A call's outcome. A stop is its own outcome, never a failure: a call whose
 *  result says "cancelled" was stopped unless the word is a cancel action's
 *  own answer or the status of a job it only reports (`cancelledCallWasStopped`).
 *  An `outcome-unknown` envelope means no result was saved before a restart and
 *  the call may have taken effect.
 *  A stored call with no result at all ended with its turn (`stopped`).
 *  A call that neither ran to its end nor was stopped failed: its error flag,
 *  a failing exit, a hook's denial. */
export function toolCallOutcome(item: TranscriptItem): ToolCallOutcome {
  if (!toolItemDone(item)) return { state: 'running', tone: 'neutral' };
  const basics = toolOutputBasics(item);
  if (basics.resultStatus === 'outcome-unknown') return { state: 'unknown', tone: 'warning' };
  if (item.stopped) return { state: 'stopped', tone: 'warning' };
  const errored = Boolean(item.isError) || Number(item.errorCount || 0) > 0;
  const text = String(item.result ?? item.rawResult ?? '');
  let reportedJobStatus = '';
  if (basics.resultStatus === 'cancelled') {
    const surface = desktopToolActivitySurface(item.name, item.args);
    const stopped = cancelledCallWasStopped(text, {
      args: surface.args,
      errored,
      command: COMMAND_TOOLS.test(surface.normalizedName),
    });
    if (stopped) return { state: 'stopped', tone: 'warning' };
    // The call went through: it cancelled what it was asked to, or read a cancelled job's status.
    reportedJobStatus = toolResultControlStatus(text) ? '' : 'cancelled';
  }
  const callFailedCount = Math.max(0, Number(item.callErrorCount || 0));
  const settled = deriveToolOutcomeTone({
    pending: false,
    groupCount: Math.max(1, Math.round(Number(item.count || 1))),
    callFailedCount,
    exitFailedCount: Math.max(0, Number(item.exitErrorCount || 0)),
    terminalStatus: item.isError && basics.hookDenied ? 'denied' : reportedJobStatus,
    partialMutation: callFailedCount > 0 && toolItemHasDiff(item),
  });
  const tone: ToolCallTone = settled === 'error' || settled === 'warning' ? settled : 'neutral';
  if (reportedJobStatus) return { state: 'done', tone };
  if (errored || tone !== 'neutral') return { state: 'failed', tone: tone === 'neutral' ? 'error' : tone };
  return { state: 'done', tone };
}

function localizedToolActivityCategory(category: string): string {
  if (category === 'Read') return t('File reading');
  if (category === 'Search') return t('Search');
  if (category === 'Load') return t('Load tools');
  if (category === 'MCP') return t('MCP tools');
  if (category === 'Skill') return t('Skills');
  if (category === 'Web Research') return t('Web research');
  if (category === 'Memory') return t('Memory');
  if (category === 'Explore') return t('Code exploration');
  if (category === 'Patch') return t('File editing');
  if (category === 'Git') return t('Git');
  if (category === 'Shell') return t('Command execution');
  if (category === 'Agent') return t('Agent');
  if (category === 'Task') return t('Background task');
  if (category === 'Setup') return t('Setup');
  if (category === 'Goal') return t('Goal');
  if (category === 'Browser') return t('Browser Use');
  if (category === 'Computer') return t('Computer Use');
  if (category === 'Terminal') return t('Terminal');
  if (category === 'Office') return t('Document work');
  if (category === 'Media') return t('Media');
  if (category === 'Tidy') return t('Code Tidy');
  if (category === 'Visualize') return t('Visualize');
  return t('External tools');
}

function toolActivityUnitKey(category: string, done: string, noun: string): string {
  return category === 'MCP' ? 'MCP' : `${category}|${done}|${noun}`;
}

function localizedToolActivityUnit(category: string, done: string, noun: string): string {
  switch (toolActivityUnitKey(category, done, noun)) {
    case 'Read|Read|file':
      return t('File reading');
    case 'Read|Read|image':
      return t('Image viewing');
    case 'Read|Read|resource':
      return t('MCP resource reading');
    case 'Search|Searched|pattern':
      return t('Content search');
    case 'Search|Found|glob':
      return t('File lookup');
    case 'Search|Found|query':
      return t('Path lookup');
    case 'Search|Listed|directory':
      return t('Folder listing');
    case 'Patch|Edited|file':
      return t('File editing');
    case 'Skill|Loaded|skill':
      return t('Skills');
    case 'MCP':
      return t('MCP tool use');
    case 'Web Research|Researched|query':
      return t('Web search');
    case 'Web Research|Fetched|URL':
      return t('Page fetching');
    case 'Web Research|Fetched|message':
      return t('Message fetching');
    case 'Memory|Checked|memory item':
      return t('Memory lookup');
    case 'Memory|Wrote|memory item':
      return t('Memory saving');
    case 'Shell|Ran|command':
      return t('Command execution');
    case 'Git|Ran|Git command':
      return t('Git commands');
    case 'Git|Staged|change':
      return t('Git staging');
    case 'Setup|Asked|user':
      return t('Questions');
    case 'Setup|Updated|plan':
      return t('Plan updates');
    case 'Setup|Reacted|message':
      return t('Reaction');
    case 'Setup|Handed over|step to user':
      return t('Hand off to user');
    case 'Setup|Listed|MCP resource':
      return t('MCP resource listing');
    case 'Setup|Listed|MCP resource template':
      return t('MCP template listing');
    case 'Setup|Selected|project':
      return t('Project selection');
    case 'Setup|Listed|project':
      return t('Project listing');
    case 'Setup|Checked|working directory':
      return t('Project check');
    case 'Git|Managed|worktree':
      return t('Worktree management');
    case 'Task|Checked|result':
      return t('Check result');
    case 'Task|Checked|running task list':
      return t('Check running tasks');
    case 'Task|Stopped|command':
      return t('Stop command');
    case 'Task|Stopped|agent':
      return t('Stop agent');
    case 'Task|Stopped|background task':
      return t('Stop background task');
    default:
      return localizedToolActivityCategory(category);
  }
}

/** Tools that are one unit whatever the action, which the subject names. */
const TOOL_NAMED_UNITS: Record<string, () => string> = {
  // Repository, PR and issue calls are named apart from local Git.
  github: () => 'GitHub',
  memory: () => t('Memory'),
  session: () => t('Session'),
  todo: () => t('Plan'),
  code_graph: () => t('Code graph'),
};

const AGENT_CALL_UNIT = 'Agent|call';
const AGENT_REPLY_UNIT = 'Agent|reply';
const COMMAND_REPORT_UNIT = 'Shell|Finished|command';

/** What a call counts as in its group: the report that a command ended in the background is no command run. */
function summaryUnit(
  item: TranscriptItem,
  kind: StartedTaskKind | undefined
): ReturnType<typeof desktopToolActivityUnit> {
  const unit = desktopToolActivityUnit(item.name, item.args, kind, item.result);
  const { type, status } = asRecord(item.args) ?? {};
  const ended = unit.category === 'Shell' && type === 'result' && status !== 'check-in';
  return ended ? { ...unit, unitKey: COMMAND_REPORT_UNIT } : unit;
}

/** What a call of the agent tool did, whoever the agent was: its details name it. */
function agentActivityUnit(args: Record<string, unknown>, result: unknown): { unitKey: string; label: string } {
  // A finished call whose arguments were never read does not say what it did.
  const unread = result != null && !Object.keys(args).length;
  const title = agentCallTitle(args, result);
  switch (unread && title === 'Agent call' ? '' : title) {
    case 'Agent call':
      return { unitKey: AGENT_CALL_UNIT, label: t('Agent call') };
    case 'Agent reply':
      return { unitKey: AGENT_REPLY_UNIT, label: t('Agent reply') };
    case 'Stop agent':
      return { unitKey: 'Task|Stopped|agent', label: t('Stop agent') };
    case 'List agents':
      return { unitKey: 'Agent|list', label: t('List agents') };
    case 'Check agent status':
      return { unitKey: 'Agent|status', label: t('Check agent status') };
    case 'Check agent result':
      return { unitKey: 'Agent|read', label: t('Check agent result') };
    case 'Clean up agents':
      return { unitKey: 'Agent|cleanup', label: t('Clean up agents') };
    case 'Merge agent changes':
      return { unitKey: 'Agent|integrate', label: t('Merge agent changes') };
    default:
      return { unitKey: 'Agent', label: t('Agent') };
  }
}

function namedToolActivityUnit(
  name: unknown,
  args: unknown,
  category: string,
  done: string,
  noun: string,
  result: unknown
): { unitKey: string; label: string } {
  const modeledName = desktopToolActivityModeledName(name, args);
  const surface = formatToolSurface(modeledName, args);
  if (category === 'MCP') {
    const mcp = parseMcpToolName(String(name || modeledName));
    const server = titleCaseMcpServer(mcp?.server || '');
    // Named units read as "<what> <which>" like every other unit: a bare
    // server or skill name in the summary line looked like a versioned token.
    if (server) return { unitKey: `MCP|${mcp.server}`, label: t('MCP {{value0}}', { value0: server }) };
  }
  if (category === 'Agent') return agentActivityUnit(asRecord(surface.args) ?? {}, result);
  if (category === 'Skill') {
    const skills = toolLoadingTargets(modeledName, surface.args);
    const skill = skills.join(', ');
    if (skill) return { unitKey: `Skill|${skill}`, label: `${t('Skill')} ${skill}` };
  }
  // One unit per step whatever the action (open, close, capture…), so the
  // summary reads "Visualize ×3" rather than one entry per action.
  if (category === 'Browser' || category === 'Computer' || category === 'Visualize') {
    return { unitKey: category, label: localizedToolActivityCategory(category) };
  }
  const named = TOOL_NAMED_UNITS[surface.normalizedName];
  if (named) return { unitKey: surface.normalizedName, label: named() };
  if (category === 'Other') {
    const label = String(surface.label || modeledName || t('Tool'));
    return { unitKey: `Other|${surface.normalizedName}`, label };
  }
  return {
    unitKey: toolActivityUnitKey(category, done, noun),
    label: localizedToolActivityUnit(category, done, noun),
  };
}

/** A card's member as a row, by the member: a member the card kept (its call unchanged) stays the row it was, so what
 *  draws it is not drawn again. */
const memberRows = new WeakMap<object, TranscriptItem>();

export function flattenedToolActivityItems(items: readonly TranscriptItem[]): TranscriptItem[] {
  const flattened: TranscriptItem[] = [];
  for (const item of items) {
    const members = item.aggregate === true && Array.isArray(item.toolMembers) ? item.toolMembers : [];
    if (members.length === 0) {
      flattened.push(item);
      continue;
    }
    members.forEach((member, index) => {
      if (!member || typeof member !== 'object' || Array.isArray(member)) return;
      const record = member as TranscriptItem;
      const id = record.id ?? `${String(item.id ?? 'aggregate')}:member:${index}`;
      let row = memberRows.get(record);
      if (row?.id !== id) {
        row = { ...record, kind: 'tool', id };
        memberRows.set(record, row);
      }
      flattened.push(row);
    });
  }
  return flattened;
}

/** Canonical surface name and arguments after the desktop aliases (`write` → `edit`). */
export function desktopToolActivitySurface(name: unknown, args: unknown): ToolActivitySurface {
  const held = args !== null && typeof args === 'object' ? toolSurfaces.get(args) : undefined;
  if (held && held.name === name) return held.surface;
  const identity = desktopToolDisplayIdentity(name, args);
  const formatted = formatToolSurface(desktopToolActivityModeledName(identity.name, identity.args), identity.args);
  const surface = {
    normalizedName: String(formatted.normalizedName),
    args: asRecord(formatted.args) ?? asRecord(identity.args) ?? {},
  };
  if (args !== null && typeof args === 'object') toolSurfaces.set(args, { name, surface });
  return surface;
}

type ToolActivitySurface = { normalizedName: string; args: Record<string, unknown> };
/** A call's surface, by its arguments object: read once, and for as long as the call's row holds those arguments. */
const toolSurfaces = new WeakMap<object, { name: unknown; surface: ToolActivitySurface }>();

/** The call's category and icon, by its tool alone: its arguments arrive after the row is painted. */
export function desktopToolActivityCategory(rawName: unknown, rawArgs: unknown): string {
  const { name, args } = desktopToolDisplayIdentity(rawName, rawArgs);
  return String(classifyToolCategory(desktopToolActivityModeledName(name, args)) || 'Other');
}

/** The report card of a generation that ended in the background as the call it reports, by the kind, file and options its
 *  result names; any other row as it is. */
export function reportedGeneration(item: TranscriptItem): TranscriptItem {
  if (reportedToolName(item.name, item.args) !== 'media') return item;
  let result: Record<string, unknown> | null = null;
  try {
    result = asRecord(JSON.parse(String(item.result ?? '').replace(/^Error:\s*/, '')));
  } catch {
    // A call that ended before its job started has a sentence for its result.
  }
  const args = { action: 'generate', kind: result?.kind, path: result?.output, options: result?.options };
  return { ...item, name: 'media', args };
}

/** What went on in the background: a command, an agent's work, or another tool's call. */
export type StartedTaskKind = 'command' | 'agent' | 'tool';

/** Tools no session has any more: their rows come from old transcripts, their arguments whole. */
const RETIRED_TOOLS = /^(?:git|cwd)$/;

/** What a call is titled and counted as. A row is painted while the model still writes the call's arguments, so its words
 *  come from the tool alone and only the count reads them. A report card (`type: 'result'`) and a retired tool's row are
 *  created whole: their words may read the arguments. The action of a `task` or `agent` call is its verb, and
 *  `startedKind` what the task a `task` call names is, where the transcript or the call's result tells it. */
function desktopToolActivityUnit(
  rawName: unknown,
  rawArgs: unknown,
  startedKind?: StartedTaskKind,
  result?: unknown
): {
  category: string;
  done: string;
  noun: string;
  unitKey: string;
  label: string;
  /** How many of the unit one call covers (3 files in one read). */
  count: number;
} {
  // A background tool call's report card (`task`, `args.tool`) reads as the tool it ran, when the transcript knows it.
  const reported = reportedToolName(rawName, rawArgs);
  if (reported) {
    const unit = desktopToolActivityUnit(reported, {});
    if (unit.category !== 'Other') return unit;
  }
  const { name, args } = desktopToolDisplayIdentity(rawName, rawArgs);
  const modeledName = desktopToolActivityModeledName(name, args);
  const surface = formatToolSurface(modeledName, args);
  const category = desktopToolActivityCategory(name, args);
  const task = surface.normalizedName === 'task';
  const whole = task || surface.args?.type === 'result' || RETIRED_TOOLS.test(surface.normalizedName);
  const words = aggregateToolCategoryEntry(modeledName, whole ? surface.args : {}, category);
  const done = String(words.done);
  const stops = task && done === 'Stopped' && (startedKind === 'command' || startedKind === 'agent');
  const noun = stops ? startedKind : String(words.noun);
  const named = namedToolActivityUnit(name, args, category, done, noun, result);
  return {
    category,
    done,
    noun,
    unitKey: named.unitKey,
    label: named.label,
    count: aggregateToolCategoryEntry(modeledName, surface.args, category).count,
  };
}

/** A row's verb names the tool's work and what it acts on, in its group line's
 *  words, one phrase from start to end; how the call ended is its outcome
 *  beside it, and what its arguments ask for its subject. */
function toolActivityRowVerb(unitKey: string): string {
  switch (unitKey) {
    // A viewed image and a read resource are files read, as their group says.
    case 'Read|Read|file':
    case 'Read|Read|image':
    case 'Read|Read|resource':
      return t('Read file');
    case 'Search|Searched|pattern':
      return t('Search code');
    case 'Search|Found|glob':
      return t('Find files');
    case 'Search|Found|query':
      return t('Find path');
    case 'Search|Listed|directory':
      return t('List directory');
    case 'Setup|Updated|plan':
      return t('Update plan');
    case 'Setup|Reacted|message':
      return t('React to message');
    case 'Patch|Edited|file':
      return t('Edit file');
    case 'Web Research|Researched|query':
      return t('Search web');
    case 'Web Research|Fetched|URL':
      return t('Fetch page');
    case 'Web Research|Fetched|message':
      return t('Fetch message');
    case 'Explore|Explored|query':
      return t('Explore code');
    case 'Shell|Ran|command':
      return t('Run command');
    case 'Git|Ran|Git command':
      return t('Run Git command');
    case 'Git|Staged|change':
      return t('Stage changes');
    case 'Browser':
      return t('Browser');
    default:
      return '';
  }
}

export function desktopToolActivityRowVerb(
  name: unknown,
  args: unknown,
  startedKind?: StartedTaskKind,
  result?: unknown
): string {
  const unit = desktopToolActivityUnit(name, args, startedKind, result);
  return toolActivityRowVerb(unit.unitKey) || unit.label;
}

export interface ToolActivityBrowserPage {
  url: string;
  /** Host, the card's title. */
  host: string;
  /** Path and query after the host; empty for a site root. */
  path: string;
}

/** A call's arguments at their root, beside the nested `input` the surface
 *  unwraps; a stored call may still carry them as JSON. */
function argumentsRoot(item: TranscriptItem): Record<string, unknown> | null {
  const root = asRecord(item.args);
  if (root || typeof item.args !== 'string') return root;
  try {
    return asRecord(JSON.parse(item.args));
  } catch {
    return null;
  }
}

/** The last page a group's finished browser calls navigated to, for the page card
 *  under the group. Running calls, failed calls and calls that name no http(s)
 *  address (a click, a snapshot, a wait on a URL fragment) leave no page. */
export function desktopToolActivityBrowserPage(items: readonly TranscriptItem[]): ToolActivityBrowserPage | null {
  let page: ToolActivityBrowserPage | null = null;
  for (const item of flattenedToolActivityItems(items)) {
    if (item.isError || !toolItemDone(item)) continue;
    const surface = desktopToolActivitySurface(item.name, item.args);
    if (surface.normalizedName !== 'browser') continue;
    const root = argumentsRoot(item);
    const action = String(root?.action ?? surface.args.action ?? '');
    if (!/^(?:navigate|open)$/.test(action)) continue;
    const address = surface.args.url ?? asRecord(root?.input)?.url ?? root?.url;
    const raw = typeof address === 'string' ? address.trim() : '';
    if (!/^https?:\/\//i.test(raw)) continue;
    try {
      const parsed = new URL(raw);
      const path = `${parsed.pathname}${parsed.search}`;
      page = { url: parsed.href, host: parsed.host, path: path === '/' ? '' : path };
    } catch {
      // Not an address the pane could load; keep the previous page.
    }
  }
  return page;
}

export interface ToolActivityTerminalRun {
  /** The call's id: one card per run. */
  id: string;
  command: string;
  /** The terminal the command went to, from the bridge's reply. */
  terminalId: string;
}

const TERMINAL_RUN_REPLY = /Terminal run: (session-terminal:[^\s·"\\]+)/;
const TERMINAL_RUN_TAB_REPLY = /Terminal run: tab ([1-9]\d*)(?=\s|·|$)/;

/** The tab of `sessionId`'s terminal a core `Terminal run: tab N` reply names; '' without one or without a session. */
function replyTabTerminalId(reply: string, sessionId: string): string {
  const tab = TERMINAL_RUN_TAB_REPLY.exec(reply)?.[1];
  if (!tab || !sessionId) return '';
  return tab === '1' ? `session-terminal:${sessionId}` : `session-terminal:${sessionId}:${tab}`;
}

/** The `terminal` runs of `items` whose reply names their terminal, each with that reply: a call still running, a failed
 *  run, a read or a list has no tab to reveal. */
function* terminalRunReplies(
  items: readonly TranscriptItem[]
): Generator<{ id: string; command: string; reply: string }> {
  for (const item of flattenedToolActivityItems(items)) {
    if (item.isError) continue;
    const surface = desktopToolActivitySurface(item.name, item.args);
    if (surface.normalizedName !== 'terminal' || surface.args.action !== 'run') continue;
    const command = typeof surface.args.command === 'string' ? surface.args.command.trim() : '';
    if (!command) continue;
    const value = item.result ?? item.rawResult;
    const reply = typeof value === 'string' ? value : JSON.stringify(value ?? '');
    if (!TERMINAL_RUN_REPLY.test(reply) && !TERMINAL_RUN_TAB_REPLY.test(reply)) continue;
    yield { id: String(item.id), command, reply };
  }
}

/** Whether a group ran a command in a side terminal, whichever session's it is. */
export function desktopToolActivityRanInTerminal(items: readonly TranscriptItem[]): boolean {
  return !terminalRunReplies(items).next().done;
}

/** The commands a group's `terminal` calls ran, for the "터미널 · … · 보기" cards. `sessionId` is the conversation the
 *  calls are in: a reply names its tab only within it. */
export function desktopToolActivityTerminalRuns(
  items: readonly TranscriptItem[],
  sessionId: string
): ToolActivityTerminalRun[] {
  const runs: ToolActivityTerminalRun[] = [];
  for (const { id, command, reply } of terminalRunReplies(items)) {
    const terminalId = TERMINAL_RUN_REPLY.exec(reply)?.[1] ?? replyTabTerminalId(reply, sessionId);
    if (terminalId) runs.push({ id, command, terminalId });
  }
  return runs;
}

const COMPUTER_REFUSAL_CODE = 'computer_capability_unavailable';
/** Computer actions that read or drive a window (the host's window-bound set). */
const COMPUTER_WINDOW_ACTIONS = new Set([
  'list_windows',
  'window_snapshot',
  'related_windows',
  'window_bounds',
  'window_capture',
  'window_predicates',
  'window_integrity',
  'list_apps',
  'verify',
  'focus_window',
  'move_window',
  'window_state',
  'close_window',
]);

export interface ComputerReadinessNotice {
  /** The refused call the notice belongs to. */
  refusalId: string;
  /** When that refused call finished. */
  refusalAt: number;
  /** A later call in the group that needed a window has since succeeded. */
  ready: boolean;
}

/** True when a Computer Use result is Linux's refusal for a missing window
 *  helper: the stable code, with `windows` among the capabilities it names. */
function refusedForWindowHelper(item: TranscriptItem): boolean {
  const meta = item.toolMeta;
  return meta?.code === COMPUTER_REFUSAL_CODE && meta.missing.includes('windows');
}
function computerCallNeedsWindow(item: TranscriptItem): boolean {
  const surface = desktopToolActivitySurface(item.name, item.args);
  const root = argumentsRoot(item);
  const named = (source: Record<string, unknown> | null | undefined) =>
    Boolean(source && (source.window_id || source.app || source.window));
  return (
    COMPUTER_WINDOW_ACTIONS.has(String(root?.action ?? surface.args.action ?? '')) ||
    named(root) ||
    named(asRecord(root?.input)) ||
    named(surface.args)
  );
}

function computerWindowCallSucceeded(item: TranscriptItem): boolean {
  return (
    desktopToolActivitySurface(item.name, item.args).normalizedName === 'computer' &&
    toolItemDone(item) &&
    !item.isError &&
    item.toolMeta?.code !== COMPUTER_REFUSAL_CODE &&
    computerCallNeedsWindow(item)
  );
}

/** The window-helper notice for a group of tool calls: set by the first
 *  Computer Use call refused for a missing window helper, and ready once a
 *  later call that needed a window succeeded in the group. */
export function desktopToolComputerReadinessNotice(items: readonly TranscriptItem[]): ComputerReadinessNotice | null {
  let notice: ComputerReadinessNotice | null = null;
  for (const [index, item] of flattenedToolActivityItems(items).entries()) {
    if (desktopToolActivitySurface(item.name, item.args).normalizedName !== 'computer') continue;
    if (!notice) {
      if (refusedForWindowHelper(item)) {
        notice = {
          refusalId: String(item.id ?? `computer:${index}`),
          refusalAt: Number(item.completedAt) || 0,
          ready: false,
        };
      }
      continue;
    }
    if (computerWindowCallSucceeded(item)) notice.ready = true;
  }
  return notice;
}

/** When the latest window-needing Computer Use call that worked in this group
 *  finished (0 = none). The chat card compares it across the groups of a turn. */
export function desktopToolComputerWindowSuccessAt(items: readonly TranscriptItem[]): number {
  let at = 0;
  for (const item of flattenedToolActivityItems(items)) {
    if (computerWindowCallSucceeded(item)) at = Math.max(at, Number(item.completedAt) || 0);
  }
  return at;
}
/** What a group says of a kind of work, and how much of it there was: files where it is about files, else calls. A kind
 *  without words here counts with the rest. */
const WORK_WORDS: Readonly<Record<string, (count: number) => string>> = {
  'Patch|Edited|file': (count) => t('edited {{count}} files', { count }),
  'Shell|Ran|command': (count) => t('ran {{count}} commands', { count }),
  'Git|Ran|Git command': (count) => t('ran {{count}} Git commands', { count }),
  'Read|Read|file': (count) => t('read {{count}} files', { count }),
  'Search|Searched|pattern': (count) => t('searched code {{count}} times', { count }),
  'Search|Found|glob': (count) => t('looked for files {{count}} times', { count }),
  'Search|Found|query': (count) => t('looked for paths {{count}} times', { count }),
  'Search|Listed|directory': (count) => t('listed folders {{count}} times', { count }),
  'Explore|Explored|query': (count) => t('explored code {{count}} times', { count }),
  code_graph: (count) => t('used the code graph {{count}} times', { count }),
  'Web Research|Researched|query': (count) => t('searched the web {{count}} times', { count }),
  'Web Research|Fetched|URL': (count) => t('fetched web pages {{count}} times', { count }),
  'Web Research|Fetched|message': (count) => t('fetched messages {{count}} times', { count }),
  'Git|Staged|change': (count) => t('staged changes {{count}} times', { count }),
  'Git|Managed|worktree': (count) => t('managed worktrees {{count}} times', { count }),
  Browser: (count) => t('used the browser {{count}} times', { count }),
  Computer: (count) => t('used the computer {{count}} times', { count }),
  Terminal: (count) => t('used the terminal {{count}} times', { count }),
  Office: (count) => t('worked on documents {{count}} times', { count }),
  Media: (count) => t('worked on media {{count}} times', { count }),
  Tidy: (count) => t('tidied code {{count}} times', { count }),
  Memory: (count) => t('used memory {{count}} times', { count }),
  Skill: (count) => t('used skills {{count}} times', { count }),
  [AGENT_CALL_UNIT]: (count) => t('called agents {{count}} times', { count }),
  [AGENT_REPLY_UNIT]: (count) => t('{{count}} agent replies', { count }),
  [COMMAND_REPORT_UNIT]: (count) => t('{{count}} commands finished', { count }),
};

/** The kinds a summary begins with, in this order: edits, commands, reads, searches. The others follow as they came. */
const FIRST_KINDS = [
  'Patch|Edited|file',
  'Shell|Ran|command',
  'Git|Ran|Git command',
  'Read|Read|file',
  'Search|Searched|pattern',
  'Search|Found|glob',
  'Search|Found|query',
  'Search|Listed|directory',
  'Explore|Explored|query',
  'code_graph',
];
const kindRank = (kind: string): number => {
  const at = FIRST_KINDS.indexOf(kind);
  return at < 0 ? FIRST_KINDS.length : at;
};

function workWords({ unit, kind, calls, files, unnamed }: Work): string {
  const count = Math.max(1, files.size + unnamed || calls);
  // A connector, and a tool known by its name, is called what its rows are.
  if (/^(?:MCP\||github$|Visualize$)/.test(kind))
    return t('used {{name}} {{count}} times', { name: unit.label, count });
  return WORK_WORDS[kind]?.(count) ?? '';
}

/** Categories whose calls are one kind of work, whatever each does. */
const WHOLE_KINDS = new Set(['Terminal', 'Office', 'Media', 'Tidy', 'Memory', 'Skill']);

/** Units that read as one phrase are one kind of work: a viewed image and a read MCP resource are files read. */
function workKind({ category, unitKey }: SummaryUnit): string {
  if (WHOLE_KINDS.has(category)) return category;
  return unitKey === 'Read|Read|image' || unitKey === 'Read|Read|resource' ? 'Read|Read|file' : unitKey;
}

type SummaryUnit = ReturnType<typeof desktopToolActivityUnit>;

const EDIT_TOOLS = /^(?:edit|write|strreplace|str_replace|str_replace_editor|search_replace)$/;

/** The files a change call names: one path, or each file section of a patch;
 *  empty when it names none. */
function changedFiles(name: unknown, args: unknown): string[] {
  const surface = desktopToolActivitySurface(name, args);
  if (EDIT_TOOLS.test(surface.normalizedName)) {
    const path = surface.args.file_path ?? surface.args.filePath ?? surface.args.path ?? surface.args.file;
    return typeof path === 'string' && path.trim() ? [path.trim()] : [];
  }
  const patch = typeof surface.args.patch === 'string' ? surface.args.patch : '';
  const files = [...patch.matchAll(/^\*\*\* (?:Add|Update|Delete) File: (.+?)\s*$/gm)].map((match) => match[1]);
  if (files.length) return files;
  // A path may hold spaces: an unrenamed file names the same path twice, a
  // renamed one its new path on the `+++` line.
  return patch
    .split(/^(?=diff --git )/m)
    .filter((section) => section.startsWith('diff --git '))
    .map(
      (section) =>
        section.match(/^diff --git a\/(.+) b\/\1[ \t]*$/m)?.[1] ?? section.match(/^\+\+\+ b\/(.+?)[ \t]*$/m)?.[1] ?? ''
    );
}

/** The files a read names. */
function readFiles(name: unknown, args: unknown): string[] {
  const surface = desktopToolActivitySurface(name, args).args;
  const named = surface.file_path ?? surface.filePath ?? surface.path ?? surface.paths ?? surface.file ?? surface.uri;
  return [named]
    .flat()
    .map((entry) => String(asRecord(entry)?.file_path ?? asRecord(entry)?.path ?? entry ?? '').trim())
    .filter(Boolean);
}

/** A plain enumeration comma; Japanese and Chinese write theirs as "、". */
function summaryListSeparator(): string {
  return /^(?:ja|zh)/.test(uiFormatLocale()) ? '、' : ', ';
}

/** The work of one kind in a group. */
interface Work {
  kind: string;
  unit: SummaryUnit;
  /** The calls its rows stand for: a row of an imported conversation stands for as many as it counts. */
  calls: number;
  /** The files read or changed, each once. */
  files: Set<string>;
  /** The files of calls that name none. */
  unnamed: number;
}

function workOf(
  rows: readonly TranscriptItem[],
  startedKindOf?: (item: TranscriptItem) => StartedTaskKind | undefined
): Work[] {
  const kinds = new Map<string, Work>();
  for (const row of rows) {
    const item = reportedGeneration(row);
    const task = desktopToolActivityCategory(item.name, item.args) === 'Task';
    const unit = summaryUnit(item, task ? namedTask({ kind: startedKindOf?.(item) }, item.result).kind : undefined);
    const kind = workKind(unit);
    let work = kinds.get(kind);
    if (!work) {
      work = { kind, unit, calls: 0, files: new Set(), unnamed: 0 };
      kinds.set(kind, work);
    }
    const calls = Math.max(1, Math.round(Number(item.count || 1)));
    work.calls += calls;
    const edits = kind === 'Patch|Edited|file';
    if (!edits && kind !== 'Read|Read|file') continue;
    const files = edits ? changedFiles(item.name, item.args).filter(Boolean) : readFiles(item.name, item.args);
    for (const file of files) work.files.add(file.replaceAll('\\', '/'));
    // Sections whose path could not be read still change a file each. A call still being written names its file later.
    if (item.provisional !== true) work.unnamed += Math.max(0, calls * (edits ? unit.count : 1) - files.length);
  }
  return [...kinds.values()];
}

/** What a group of calls did, the kinds of work in a fixed order and three of them at most, then how many more calls there
 *  were: what the calls set out to do, whatever became of them, which their own rows show. `total`: how many calls it
 *  stands for, where not all of them are here. */
export function toolWorkSummary(
  items: readonly TranscriptItem[],
  {
    startedKindOf,
    total = 0,
  }: { startedKindOf?: (item: TranscriptItem) => StartedTaskKind | undefined; total?: number } = {}
): string {
  const works = workOf(flattenedToolActivityItems(items), startedKindOf);
  const count = Math.max(
    total,
    works.reduce((sum, { calls }) => sum + calls, 0)
  );
  const told = works
    .map((work) => ({ work, words: workWords(work) }))
    .filter(({ words }) => words)
    .sort((a, b) => kindRank(a.work.kind) - kindRank(b.work.kind))
    .slice(0, 3);
  if (told.length === 0) return t('{{count}} tools used', { count });
  const phrases = told.map(({ words }) => words).join(summaryListSeparator());
  const more = count - told.reduce((sum, { work }) => sum + work.calls, 0);
  const said = more > 0 ? t('{{phrases}} and made {{count}} more tool calls', { phrases, count: more }) : phrases;
  return said.charAt(0).toLocaleUpperCase(uiFormatLocale()) + said.slice(1);
}

type RunningKind = 'read' | 'edit' | 'command' | 'search' | 'fetch';
/** What runs of each unit, for one call and for several at the same time. */
const RUNNING_UNITS: Readonly<Partial<Record<string, RunningKind>>> = {
  'Read|Read|file': 'read',
  'Patch|Edited|file': 'edit',
  'Shell|Ran|command': 'command',
  'Git|Ran|Git command': 'command',
  'Search|Searched|pattern': 'search',
  'Search|Found|glob': 'search',
  'Search|Found|query': 'search',
  'Search|Listed|directory': 'search',
  'Explore|Explored|query': 'search',
  'Web Research|Researched|query': 'search',
  'Web Research|Fetched|URL': 'fetch',
};
/** Lookups whose own name says more of what goes on than "searching for" what they name. */
const NAMED_LOOKUPS = new Set(['Explore|Explored|query', 'Search|Listed|directory']);
const TARGET = '\u0000';

function runningOne(kind: RunningKind): string {
  const options = { target: TARGET };
  if (kind === 'read') return t('Reading {{target}}', options);
  if (kind === 'edit') return t('Editing {{target}}', options);
  if (kind === 'command') return t('Running {{target}}', options);
  if (kind === 'search') return t('Searching for {{target}}', options);
  return t('Fetching {{target}}', options);
}

/** What a call does whose subject is code, a pattern or a command as it was typed: that is read in its own row. */
function runningCode(unit: string, verb: string): string {
  if (RUNNING_UNITS[unit] === 'command') return t('Running a command');
  if (unit === 'Search|Searched|pattern') return t('Searching code');
  if (unit === 'Search|Found|glob' || unit === 'Search|Found|query') return t('Finding files');
  return verb;
}

/** The order the kinds of work of calls made together are told in; undefined: all others. */
const RUNNING_ORDER: readonly (RunningKind | undefined)[] = ['edit', 'command', 'read', 'search', 'fetch', undefined];

function runningMany(kind: RunningKind | undefined, count: number): string {
  if (kind === 'read') return t('Reading {{count}} files', { count });
  if (kind === 'edit') return t('Editing {{count}} files', { count });
  if (kind === 'command') return t('Running {{count}} commands', { count });
  if (kind === 'search') return t('Running {{count}} searches', { count });
  if (kind === 'fetch') return t('Fetching {{count}} pages', { count });
  return t('Running {{count}} tools', { count });
}

/** What the calls made at the same time say on one line: one by its name and what it works on (`detail`, between the words
 *  around it; code has none), several by the number of each kind. `kind`: the sentence, whatever its numbers. */
export function runningCallWords(
  calls: readonly TranscriptItem[],
  present: (call: TranscriptItem) => { verb: string; headerSubject: string; subjectKind: string }
): { text: string; detail?: string; after?: string; kind?: string } {
  const units = calls.map((call) => workKind(desktopToolActivityUnit(call.name, call.args)));
  const kinds = units.map((unit) => RUNNING_UNITS[unit]);
  if (calls.length > 1) {
    const told = RUNNING_ORDER.filter((one) => kinds.includes(one));
    const phrases = told.map((one) => runningMany(one, kinds.filter((other) => other === one).length));
    const [first = '', ...rest] = phrases;
    const text = [
      first,
      ...rest.map((phrase) => phrase.charAt(0).toLocaleLowerCase(uiFormatLocale()) + phrase.slice(1)),
    ].join(summaryListSeparator());
    return { text, kind: 'many' };
  }
  const [kind] = kinds;
  const { verb, headerSubject, subjectKind } = present(calls[0] as TranscriptItem);
  if (!headerSubject) return { text: verb };
  // A command's description says what goes on by itself.
  if (kind === 'command' && subjectKind === 'text') return { text: headerSubject };
  const [unit = ''] = units;
  if (subjectKind === 'code') return { text: runningCode(unit, verb) };
  if (!kind || NAMED_LOOKUPS.has(unit)) return { text: verb, detail: headerSubject };
  const [text = '', after = ''] = runningOne(kind).split(TARGET);
  return { text: text.trim(), detail: headerSubject, after: after.trim() };
}

/** The work-unit name a call is counted under. */
export function desktopToolActivityUnitLabel(
  name: unknown,
  args: unknown,
  startedKind?: StartedTaskKind,
  result?: unknown
): string {
  return desktopToolActivityUnit(name, args, startedKind, result).label;
}
