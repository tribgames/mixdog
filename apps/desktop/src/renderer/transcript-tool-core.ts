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
import { deriveToolOutcomeTone } from '../../../../packages/protocol-client/src/rows/tool-card-model.mjs';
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

export interface ToolCardModel {
  pending: boolean;
  labelText: string;
  summaryText: string;
  headerFailure?: ToolHeaderFailure | null;
  failureInfo?: ToolHeaderFailure | null;
  headerFailureText: string;
  detailLine: string;
  detailIsPlaceholder: boolean;
  terminalStatus: string;
}

export function isHookApprovalDenialToolItem(item: TranscriptItem) {
  return Boolean(item.isError) && toolOutputBasics(item).hookDenied;
}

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

const COMMAND_TOOLS = /^(?:shell|bash|bash_session|shell_command|job_wait)$/;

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

export function toolActivityItemTone(item: TranscriptItem): ToolCallTone {
  return toolCallOutcome(item).tone;
}

function localizedToolActivityCategory(category: string): string {
  if (category === 'Read') return t('File reading');
  if (category === 'Search') return t('Search');
  if (category === 'Load') return t('Tool loading');
  if (category === 'MCP') return t('MCP tools');
  if (category === 'Skill') return t('Skills');
  if (category === 'Web Research') return t('Web research');
  if (category === 'Memory') return t('Memory');
  if (category === 'Explore') return t('Code exploration');
  if (category === 'Patch') return t('File editing');
  if (category === 'Git') return t('Git');
  if (category === 'Shell') return t('Command execution');
  if (category === 'Agent') return t('Agents');
  if (category === 'Task') return t('Tasks');
  if (category === 'Setup') return t('Setup');
  if (category === 'Goal') return t('Goal');
  if (category === 'Browser') return t('Browser Use');
  if (category === 'Computer') return t('Computer Use');
  if (category === 'Terminal') return t('Terminal');
  if (category === 'Office') return t('Document work');
  if (category === 'Media') return t('Media generation');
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
    case 'Read|Read|code map':
      return t('Code structure');
    case 'Search|Searched|pattern':
      return t('Content search');
    case 'Search|Found|glob':
      return t('File lookup');
    case 'Search|Found|query':
      return t('Path lookup');
    case 'Search|Listed|directory':
      return t('Folder listing');
    case 'Search|Mapped|symbol':
      return t('Symbol lookup');
    case 'Patch|Created|file':
      return t('File creation');
    case 'Patch|Edited|file':
      return t('File editing');
    case 'Patch|Deleted|file':
      return t('File deletion');
    case 'Patch|Changed|file':
      return t('File changes');
    case 'Patch|Checked|file':
      return t('Patch check');
    case 'Load|Loaded|tool':
    case 'Load|Loaded|query':
      return t('Tool loading');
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
    case 'Memory|Deleted|memory item':
      return t('Memory deletion');
    case 'Memory|Listed|memory item':
      return t('Memory listing');
    case 'Shell|Ran|command':
      return t('Command execution');
    case 'Git|Ran|Git command':
      return t('Git commands');
    case 'Git|Staged|change':
      return t('Git staging');
    case 'Agent|Called|agent':
      return t('Agent calls');
    case 'Agent|Checked|agent':
      return t('Agent status');
    case 'Agent|Completed|agent':
      return t('Agent responses');
    case 'Agent|Failed|agent':
      return t('Agent failures');
    case 'Agent|Cancelled|agent':
      return t('Agent cancellations');
    case 'Agent|Ended|agent':
      return t('Ended agents');
    case 'Task|Checked|task':
      return t('Task status');
    case 'Task|Waited for|task':
      return t('Task waiting');
    case 'Task|Listed|task':
      return t('Task listing');
    case 'Task|Cancelled|task':
      return t('Task cancellation');
    case 'Setup|Selected|project':
      return t('Project selection');
    case 'Setup|Listed|project':
      return t('Project listing');
    case 'Terminal|Listed|terminal tab':
      return t('Terminal tabs');
    case 'Terminal|Read|terminal output':
      return t('Terminal output');
    case 'Terminal|Ran|terminal command':
      return t('Terminal commands');
    case 'Media|Generated|image':
      return t('Image generation');
    case 'Media|Generated|video':
      return t('Video generation');
    case 'Media|Checked|media job':
      return t('Media status');
    case 'Media|Cancelled|media job':
      return t('Media cancellation');
    case 'Media|Listed|media catalog':
      return t('Media catalog');
    case 'Office|Read|document action':
      return t('Document reading');
    case 'Tidy|Previewed|cleanup pass':
      return t('Tidy preview');
    case 'Tidy|Installed|cleanup engine':
      return t('Tidy install');
    case 'Tidy|Scanned|project':
      return t('Tidy scan');
    case 'Tidy|Checked|cleanup action':
      return t('Tidy check');
    case 'Tidy|Read|cleanup rules':
      return t('Tidy rules');
    case 'Tidy|Read|cleanup results':
      return t('Tidy results');
    case 'Setup|Checked|working directory':
      return t('Project check');
    case 'Setup|Asked|user':
      return t('Questions');
    case 'Setup|Updated|plan':
      return t('Plan updates');
    case 'Setup|Viewed|plan':
      return t('Plan view');
    case 'Setup|Reacted|message':
      return t('Reaction');
    case 'Setup|Handed over|step to user':
      return t('Hand off to user');
    case 'Setup|Listed|worktree':
      return t('Worktree management');
    case 'Setup|Listed|MCP resource':
      return t('MCP resource listing');
    case 'Setup|Listed|MCP resource template':
      return t('MCP template listing');
    case 'Git|Managed|worktree':
      return t('Worktree management');
    case 'Setup|Created|session':
      return t('Session creation');
    case 'Setup|Sent to|session':
      return t('Session message');
    case 'Setup|Sent|report':
      return t('Result delivery');
    case 'Setup|Checked|session':
      return t('Session status');
    case 'Setup|Renamed|session':
    case 'Setup|Closed|session':
    case 'Setup|Forked|session':
    case 'Setup|Cancelled|session':
    case 'Setup|Deleted|session':
    case 'Setup|Favorited|session':
    case 'Setup|Unfavorited|session':
    case 'Setup|Archived|session':
    case 'Setup|Unarchived|session':
    case 'Setup|Scheduled|compaction':
      return t('Session management');
    default:
      return localizedToolActivityCategory(category);
  }
}

function namedToolActivityUnit(
  name: unknown,
  args: unknown,
  category: string,
  done: string,
  noun: string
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
  // Repository, PR and issue calls are one unit, named apart from local Git.
  if (surface.normalizedName === 'github') return { unitKey: 'GitHub', label: 'GitHub' };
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

export function desktopToolActivityCategory(rawName: unknown, rawArgs: unknown): string {
  const { name, args } = desktopToolDisplayIdentity(rawName, rawArgs);
  const modeledName = desktopToolActivityModeledName(name, args);
  const surface = formatToolSurface(modeledName, args);
  if (surface.normalizedName === 'browser' || surface.normalizedName === 'browser_devtools') return 'Browser';
  if (surface.normalizedName === 'computer') return 'Computer';
  return String(classifyToolCategory(modeledName, surface.args) || 'Other');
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

/** `generate_image` / `generate_video` name a generation like `generate` with a
 *  kind; the shared unit table would count them as a media status check. */
function mediaGenerateArgs(surface: { normalizedName: string; args: unknown }): unknown {
  if (surface.normalizedName !== 'media') return surface.args;
  const args = asRecord(surface.args) ?? {};
  const match = /^generate[_-]?(image|video)$/i.exec(String(args.action || ''));
  return match ? { ...args, action: 'generate', kind: match[1].toLowerCase() } : args;
}

function desktopToolActivityUnit(
  rawName: unknown,
  rawArgs: unknown,
  /** The call's output describes tools (`ToolOutputBasics.described`): a bridge load_tool describes, it never loads. */
  described = false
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
    const unit = desktopToolActivityUnit(reported, {}, described);
    if (unit.category !== 'Other') return unit;
  }
  const { name, args } = desktopToolDisplayIdentity(rawName, rawArgs);
  const modeledName = desktopToolActivityModeledName(name, args);
  const surface = formatToolSurface(modeledName, args);
  const category = desktopToolActivityCategory(modeledName, surface.args);
  const entry = aggregateToolCategoryEntry(modeledName, mediaGenerateArgs(surface), category) as {
    done?: string;
    noun?: string;
    count?: number;
  } | null;
  if (category === 'Load' && described) {
    return {
      category,
      done: 'Described',
      noun: 'tool',
      unitKey: 'Load|Described|tool',
      label: t('Tool description'),
      count: Math.max(1, Math.round(Number(entry?.count || 1))),
    };
  }
  const done = String(entry?.done || '');
  const noun = String(entry?.noun || '');
  const named = namedToolActivityUnit(name, args, category, done, noun);
  return {
    category,
    done,
    noun,
    unitKey: named.unitKey,
    label: named.label,
    count: Math.max(1, Math.round(Number(entry?.count || 1))),
  };
}

/** A row's verb names the work its arguments ask for and what it acts on, in
 *  its group line's words, one phrase from start to end; how the call ended is
 *  its outcome beside it. A tool-named row ("Agent", "Task", "Browser") keeps
 *  its action in the subject. */
function toolActivityRowVerb(category: string, done: string, noun: string, applying: boolean): string {
  switch (toolActivityUnitKey(category, done, noun)) {
    // A viewed image and a read resource are files read, as their group says.
    case 'Read|Read|file':
    case 'Read|Read|image':
    case 'Read|Read|resource':
      return t('Read file');
    case 'Read|Read|code map':
      return t('Code structure');
    case 'Search|Searched|pattern':
      return t('Search code');
    case 'Search|Found|glob':
      return t('Find files');
    case 'Search|Found|query':
      return t('Find path');
    case 'Search|Mapped|symbol':
      return t('Find symbol');
    case 'Search|Listed|directory':
      return t('List directory');
    case 'Terminal|Listed|terminal tab':
      return t('List tabs');
    case 'Terminal|Read|terminal output':
      return t('Read output');
    case 'Terminal|Ran|terminal command':
      return t('Run terminal command');
    case 'Setup|Updated|plan':
      return t('Update plan');
    case 'Setup|Reacted|message':
      return t('React to message');
    case 'Patch|Created|file':
      return t('Create file');
    case 'Patch|Edited|file':
    case 'Patch|Changed|file':
      return applying ? t('Editing') : t('Edit file');
    case 'Patch|Deleted|file':
      return t('Delete file');
    case 'Patch|Checked|file':
      return t('Check patch');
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
    case 'Tidy|Tidied|cleanup pass':
      return t('Tidy code');
    case 'Browser|Browsed|action':
      return t('Browser');
    case 'Agent|Called|agent':
    case 'Agent|Checked|agent':
    case 'Agent|Completed|agent':
    case 'Agent|Failed|agent':
    case 'Agent|Cancelled|agent':
    case 'Agent|Ended|agent':
    // A session's report shares the verb only: it counts as its own unit, never as an agent call.
    case 'Setup|Sent|report':
      return t('Agent');
    case 'Task|Checked|task':
    case 'Task|Waited for|task':
    case 'Task|Listed|task':
    case 'Task|Cancelled|task':
      return t('Task');
    default:
      return '';
  }
}

export function desktopToolActivityRowVerb(name: unknown, args: unknown, described = false, applying = false): string {
  const unit = desktopToolActivityUnit(name, args, described);
  return toolActivityRowVerb(unit.category, unit.done, unit.noun, applying) || unit.label;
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

/** The commands a group's `terminal` calls ran, for the "터미널 · … · 보기" cards.
 *  Only a run whose reply names its terminal leaves a card: a call still
 *  running, a failed run, a read or a list has no tab to reveal. */
export function desktopToolActivityTerminalRuns(
  items: readonly TranscriptItem[],
  sessionId = ''
): ToolActivityTerminalRun[] {
  const runs: ToolActivityTerminalRun[] = [];
  for (const item of flattenedToolActivityItems(items)) {
    if (item.isError) continue;
    const surface = desktopToolActivitySurface(item.name, item.args);
    if (surface.normalizedName !== 'terminal' || surface.args.action !== 'run') continue;
    const command = typeof surface.args.command === 'string' ? surface.args.command.trim() : '';
    if (!command) continue;
    const value = item.result ?? item.rawResult;
    const reply = typeof value === 'string' ? value : JSON.stringify(value ?? '');
    const terminalId = TERMINAL_RUN_REPLY.exec(reply)?.[1] ?? replyTabTerminalId(reply, sessionId);
    if (terminalId) runs.push({ id: String(item.id), command, terminalId });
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
function toolActivitySummaryPhrase(unit: SummaryUnit, count: number): string {
  const singular = count === 1 && uiFormatLocale() !== 'ko';
  switch (unit.unitKey) {
    case 'Read|Read|file':
      return singular ? t('Read file') : t('Read {{count}} files', { count });
    case 'Search|Searched|pattern':
      return singular ? t('Search code') : t('Search {{count}} patterns', { count });
    // A glob call counts its patterns: how many files they matched is the row's outcome.
    case 'Search|Found|glob':
      return singular ? t('Find files') : t('Find files for {{count}} patterns', { count });
    case 'Search|Found|query':
      return singular ? t('Find path') : t('Find {{count}} paths', { count });
    case 'Search|Listed|directory':
      return singular ? t('List directory') : t('List {{count}} directories', { count });
    case 'Search|Mapped|symbol':
      return singular ? t('Find symbol') : t('Find {{count}} symbols', { count });
    // File changes always carry their count ("파일 1개 수정"), as commands do.
    case 'Patch|Created|file':
      return t('Create {{count}} files', { count });
    case 'Patch|Edited|file':
      return t('Edit {{count}} files', { count });
    case 'Patch|Changed|file':
      return t('Change {{count}} files', { count });
    case 'Patch|Deleted|file':
      return t('Delete {{count}} files', { count });
    case 'Web Research|Researched|query':
      return singular ? t('Search web') : t('Search web {{count}} times', { count });
    case 'Web Research|Fetched|URL':
      return singular ? t('Fetch page') : t('Fetch {{count}} pages', { count });
    case 'Web Research|Fetched|message':
      return singular ? t('Fetch message') : t('Fetch {{count}} messages', { count });
    case 'Explore|Explored|query':
      return singular ? t('Explore code') : t('Explore {{count}} questions', { count });
    case 'Shell|Ran|command':
      return t('Run {{count}} commands', { count });
    case 'Git|Ran|Git command':
      return singular ? t('Run Git command') : t('Run {{count}} Git commands', { count });
    case 'Git|Staged|change':
      return count === 1 ? t('Stage changes') : t('Stage {{count}} changes', { count });
    // Browser and Computer calls are one unit keyed by the category itself
    // (namedToolActivityUnit).
    case 'Browser':
      return singular ? t('Browser action') : t('Browser {{count}} actions', { count });
    case 'Computer':
      return singular ? t('Computer action') : t('Computer {{count}} actions', { count });
    case 'Office|Edited|document action':
      return count === 1 ? t('Office action') : t('Office {{count}} actions', { count });
    case 'Media|Generated|image':
    case 'Media|Generated|video':
      return count === 1 ? t('Generate media') : t('Generate {{count}} media', { count });
    case 'Tidy|Tidied|cleanup pass':
      return count === 1 ? t('Tidy code') : t('Tidy code {{count}} times', { count });
    case 'Agent|Called|agent':
      return count === 1 ? t('Call agent') : t('Call {{count}} agents', { count });
    case 'Agent|Completed|agent':
      return count === 1 ? t('Agent response') : countedUnitLabel(unit.label, count);
    case 'Task|Checked|task':
      return count === 1 ? t('Check task') : t('Check {{count}} tasks', { count });
    case 'Task|Waited for|task':
      return count === 1 ? t('Wait for task') : t('Wait for {{count}} tasks', { count });
    case 'Task|Listed|task':
      return t('List tasks');
    case 'Task|Cancelled|task':
      return count === 1 ? t('Cancel task') : t('Cancel {{count}} tasks', { count });
    default:
      return countedUnitLabel(unit.label, count);
  }
}

/** A unit without a count phrase of its own: its name, then how many it covers
 *  ("Visualize ×3", Korean "워크트리 관리 4회" like the other counted labels).
 *  A bare trailing number read as part of the name. */
function countedUnitLabel(label: string, count: number): string {
  if (count <= 1) return label;
  return t('{{label}} ×{{count}}', { label, count });
}

/** Units that read as one phrase share one summary entry: a viewed image and a
 *  read MCP resource are files read, so they join "Read N files" instead of
 *  repeating it. */
function summaryUnitKey(unitKey: string): string {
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

/** A plain enumeration comma; Japanese and Chinese write theirs as "、". */
function summaryListSeparator(): string {
  return /^(?:ja|zh)/.test(uiFormatLocale()) ? '、' : ', ';
}

interface WorkTally {
  /** What the calls cover. */
  count: number;
  /** A change unit's distinct files. */
  files: Set<string>;
  /** Units of change calls that name no file. */
  unnamed: number;
}

/** How many of a unit a tally covers: a change counts the files it names. */
function workCount(unit: SummaryUnit, tally: WorkTally): number {
  return unit.category === 'Patch' && tally.files.size ? tally.files.size + tally.unnamed : tally.count;
}

interface SummaryEntry {
  unit: SummaryUnit;
  countPending: boolean;
  /** What the calls set out to do. */
  asked: WorkTally;
}

function pendingLookupCount(item: TranscriptItem, unitKey: string): boolean {
  if (item.provisional !== true) return false;
  const { args } = desktopToolActivitySurface(item.name, item.args);
  switch (unitKey) {
    case 'Search|Found|glob':
      return !args.pattern && !args.glob;
    case 'Search|Searched|pattern':
      return !args.pattern && !args.query;
    case 'Read|Read|file':
      return !args.file_path && !args.path;
    case 'Search|Mapped|symbol':
      return !args.symbols && !args.files;
    case 'Explore|Explored|query':
    case 'Web Research|Researched|query':
      return !args.query;
    default:
      return false;
  }
}

function summaryEntryPhrase(entry: SummaryEntry): string {
  const { unit } = entry;
  if (entry.countPending && !entry.asked.count) return toolActivityRowVerb(unit.category, unit.done, unit.noun, false);
  return toolActivitySummaryPhrase(unit, workCount(unit, entry.asked));
}

/** The group summary in first-call order. It names what the calls set out to
 *  do and reads the same while they run and after they end, whatever their
 *  outcome: failures and stops show on the calls' own rows. */
export function toolActivitySummaryParts(items: readonly TranscriptItem[]) {
  const groups = new Map<string, SummaryEntry>();
  for (const row of flattenedToolActivityItems(items)) {
    const item = reportedGeneration(row);
    const unit = desktopToolActivityUnit(item.name, item.args, Boolean(toolOutputBasics(item).described));
    const unitKey = summaryUnitKey(unit.unitKey);
    let entry = groups.get(unitKey);
    if (!entry) {
      entry = {
        unit: { ...unit, unitKey },
        countPending: false,
        asked: { count: 0, files: new Set(), unnamed: 0 },
      };
      groups.set(unitKey, entry);
    }
    if (pendingLookupCount(item, unitKey)) {
      entry.countPending = true;
      continue;
    }
    const files = unit.category === 'Patch' ? changedFiles(item.name, item.args).filter(Boolean) : [];
    entry.asked.count += Math.max(1, Math.round(Number(item.count || 1))) * unit.count;
    for (const file of files) entry.asked.files.add(file);
    // Sections whose path could not be read still change a file each.
    if (unit.category === 'Patch') entry.asked.unnamed += Math.max(0, unit.count - files.length);
  }
  const phrases: { key: string; text: string; name: string }[] = [];
  const separator = summaryListSeparator();
  for (const entry of groups.values()) {
    const text = summaryEntryPhrase(entry);
    if (text)
      phrases.push({ key: entry.unit.unitKey, text: phrases.length ? separator + text : text, name: entry.unit.label });
  }
  return { phrases, label: phrases.map((phrase) => phrase.text).join('') };
}

export function desktopToolActivitySummary(items: readonly TranscriptItem[]): string {
  return toolActivitySummaryParts(items).label;
}

/** The work-unit name a call is counted under. */
export function desktopToolActivityUnitLabel(name: unknown, args: unknown, described = false): string {
  return desktopToolActivityUnit(name, args, described).label;
}
