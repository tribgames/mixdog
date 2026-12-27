import {
  AGENT_SURFACE_BRIEF_MAX,
  STATUS_SEPARATOR,
  compactParts,
  displayToolPath,
  firstText,
  isMcpToolName,
  normalizeToolName,
  parseToolArgs,
  pluralize,
  titleStatus,
  titleWord,
  truncateSingleLine,
  truncateToolText,
} from './tool-primitives.mjs';
import { isCancelAction, toolResultTerminalStatus } from './tool-status.mjs';
import { isViewHeader, replacesBatchHeader } from './read-row-numbers.mjs';
import { parseTaskNotification } from '../shared/task-notification-envelope.mjs';
import { gitResultError, gitResultExitCode, worktreeRefusal } from './tool-card-model/git-result.mjs';
import { mediaResultSummary } from './tool-card-model/media-result.mjs';

const keepOriginal = (_key, original) => original;

// Catalog keys (shared with the desktop renderer) for phrases authored here.
const COUNT_KEYS = new Map(
  [
    'lines',
    'matches',
    'files',
    'entries',
    'candidates',
    'results',
    'skills',
    'items',
    'memories',
    'messages',
    'agents',
    'tasks',
    'references',
    'definitions',
    'symbols',
    'callers',
    'callees',
  ].map((noun) => [noun, `{{count}} ${noun}`])
);

const STATUS_KEYS = new Map(
  ['Completed', 'Failed', 'Cancelled', 'Finished', 'Running', 'Queued', 'Pending', 'Timed out', 'Interrupted'].map(
    (status) => [status.toLowerCase(), status]
  )
);

const STATUS_WORD_KEYS = [
  [/^(?:completed?|done|success|succeeded)$/, 'Completed'],
  [/^(?:failed?|error|killed)$/, 'Failed'],
  [/^(?:cancelled|canceled|cancel)$/, 'Cancelled'],
  [/^outcome_unknown$/, 'Interrupted'],
  [/^(?:timeout|timed_out)$/, 'Timed out'],
  [/^(?:queued|running|pending|finished)$/, null],
];

// One status vocabulary for every result: queued, running, completed, failed,
// cancelled, timed out and pending, in the active language.
function localizeStatus(raw, translate) {
  const word = String(raw ?? '')
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
  for (const [pattern, key] of STATUS_WORD_KEYS) {
    if (!pattern.test(word)) continue;
    const statusKey = key ?? STATUS_KEYS.get(word);
    return translate(statusKey, statusKey, {});
  }
  return titleStatus(raw);
}

const BARE_CANCELLED_RE = /^(?:cancelled|canceled)[.!]?$/i;
const BARE_STATUS_WORD_RE = /^(?:cancelled|canceled|failed|timed out|timeout)[.!]?$/i;

function bareStatusWord(word, translate) {
  return localizeStatus(word.replace(/[.!]$/, ''), translate);
}

// Explicit source ownership for catalogs: these keys describe UI authored by
// this module, never tool output or interpolated identifiers.
export const TOOL_RESULT_UI_KEYS = Object.freeze([
  ...COUNT_KEYS.values(),
  ...STATUS_KEYS.values(),
  'Image',
  'No output',
  'No results',
  'No agents or tasks',
  'Exit {{code}}',
  'Loaded {{name}}',
  'Used {{name}}',
  'Shell task {{status}} (exit {{code}})',
  'Background tasks: {{count}}',
]);

function countLabel(translate, n, singular, plural) {
  const noun = pluralize(n, singular, plural);
  const original = `${n} ${noun}`;
  const key = COUNT_KEYS.get(pluralize(2, singular, plural).toLowerCase());
  return key ? translate(key, original, { count: n }) : original;
}

function exitLabel(translate, code) {
  return translate('Exit {{code}}', `Exit ${code}`, { code });
}

function noOutput(translate) {
  return translate('No output', '(No Output)');
}

function countNonEmptyLines(text) {
  return String(text ?? '')
    .split('\n')
    .filter((line) => line.trim()).length;
}

// What the runtime writes for a lookup that returned no entry: a parenthesized
// note, with its arguments after it. A listed path is never one of these.
const EMPTY_LOOKUP_NOTE_RE =
  /^\((?:(?:no files found(?: yet)?|no matches|no symbols|no references|no callers|no call sites|no entries match filter|empty directory)\)(?=\s|$)|no fuzzy match for "|no symbol matches |no symbols matching |no entries after offset=)/;
// Lines the runtime adds around a note: another note, a `# section` or comment,
// a `...`/`[warning]` marker, a `graph: …` field.
const LOOKUP_ANNOTATION_RE = /^(?:\(|#|\.\.\.|…|\[|[a-z][a-z ]*: )/;

/** Whether a lookup's output (glob, find, list, a symbol search) is the
 *  runtime's own note that it found nothing, and no entry follows it. */
export function isEmptyLookupResult(text) {
  const trimmed = String(text ?? '').trim();
  // A note is short; a listing this long holds entries.
  if (!trimmed || trimmed.length > 4000) return false;
  const lines = trimmed
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
  return EMPTY_LOOKUP_NOTE_RE.test(lines[0]) && lines.every((line) => LOOKUP_ANNOTATION_RE.test(line));
}

function looksLikeZeroResultText(text) {
  const trimmed = String(text ?? '').trim();
  if (!trimmed) return false;
  // Only trust short, single-line-ish payloads — a real listing that merely
  // CONTAINS the words "no matches" somewhere must not be zeroed.
  if (trimmed.length > 200 || trimmed.includes('\n')) return false;
  return (
    /^\(?\s*(?:no|0)\s+(?:fuzzy\s+)?(?:match(?:es)?|results?|files?|entries|candidates?|hits?)\b/i.test(trimmed) ||
    /^\(?\s*(?:empty|none)\s*\)?$/i.test(trimmed) ||
    /^no\s+\S+\s+(?:found|matched)\b/i.test(trimmed)
  );
}

function splitPathAndDelta(value, explicitDelta = '') {
  let path = String(value ?? '').trim();
  let delta = String(explicitDelta ?? '').trim();
  if (!delta) {
    const sep = path.lastIndexOf(' — ');
    if (sep !== -1) {
      delta = path.slice(sep + 3).trim();
      path = path.slice(0, sep).trim();
    }
  }
  return { path, delta };
}

export function parseLineDelta(delta) {
  const totals = { added: 0, removed: 0, seen: false };
  // Summaries also contain filenames. Only whole delta fields may contribute:
  // scanning arbitrary signed numbers turns report-20260920.md into deletions.
  for (const field of String(delta ?? '').split(/[·,()\r\n]/)) {
    if (!/^\s*[+-]\s*\d+(?:\s*lines?)?(?:(?:\s*\/\s*|\s+)[+-]\s*\d+(?:\s*lines?)?)*\s*$/i.test(field)) continue;
    for (const match of field.matchAll(/([+-])\s*(\d+)/g)) {
      const n = Number(match[2]) || 0;
      totals.seen = true;
      if (match[1] === '+') totals.added += n;
      else totals.removed += n;
    }
  }
  return totals;
}

export function formatLineDelta(totals) {
  if (!totals?.seen) return '';
  const added = Number(totals.added) || 0;
  const removed = Number(totals.removed) || 0;
  if (added === 0 && removed === 0) return '';
  const parts = [];
  if (added > 0) parts.push(`+${added} ${pluralize(added, 'line')}`);
  if (removed > 0) parts.push(`-${removed} ${pluralize(removed, 'line')}`);
  return parts.join(STATUS_SEPARATOR);
}

export function parseUpdateSummary(text) {
  const match = /^(Updated|Created|Deleted|Moved|Checked)\s+(.+?)(?:\s+·\s+|$)/i.exec(String(text || '').trim());
  if (!match) return null;
  const action = titleWord(match[1]);
  const target = match[2].trim();
  const fileCountMatch = /^(\d+)\s+Files?$/i.exec(target);
  const totals = parseLineDelta(text);
  return {
    action,
    file: fileCountMatch ? '' : target,
    fileCount: fileCountMatch ? Number(fileCountMatch[1]) || 0 : 0,
    added: totals.added,
    removed: totals.removed,
    seen: totals.seen,
  };
}

/** Heuristic: does the text look like a line-oriented listing rather than prose? */
function looksLineOriented(text) {
  const lines = String(text ?? '')
    .split('\n')
    .filter((line) => line.trim());
  if (lines.length === 0) return false;
  // Prose tends to be a few long sentences; listings are many shorter rows.
  const longLines = lines.filter((line) => line.trim().length > 200).length;
  return longLines === 0;
}

function summarizeUpdateResult(text, args) {
  // A dry_run patch validates without writing, so the collapsed detail must not
  // claim a real mutation ("Updated/Created/Deleted foo.js"). Map every action
  // to "Checked" wording, matching the dry-run header (Checking/Checked).
  const parsedArgs = parseToolArgs(args);
  const isDryRun = parsedArgs.dry_run === true;
  const changed = [];
  for (const line of String(text ?? '').split('\n')) {
    const ok = /^\s*OK\s+(modify|add|delete|create)\s+(.+?)\s*$/i.exec(line);
    if (ok) {
      const { path, delta } = splitPathAndDelta(ok[2]);
      changed.push({ action: ok[1].toLowerCase(), path, delta });
      continue;
    }
    const edited = /^\s*(Edited|Created|Updated|Wrote):\s+(.+?)(?:\s+\(([^)]+)\))?\s*$/i.exec(line);
    if (edited) {
      const { path, delta } = splitPathAndDelta(edited[2], edited[3] || '');
      changed.push({ action: edited[1].toLowerCase(), path, delta });
    }
  }
  if (changed.length === 1) {
    const item = changed[0];
    let action = 'Updated';
    if (isDryRun) action = 'Checked';
    else if (item.action === 'delete') action = 'Deleted';
    else if (['add', 'create', 'created'].includes(item.action)) action = 'Created';
    return compactParts([`${action} ${displayToolPath(item.path)}`, formatLineDelta(parseLineDelta(item.delta))]);
  }
  if (changed.length > 1) {
    const totals = changed.reduce(
      (acc, item) => {
        const delta = parseLineDelta(item.delta);
        acc.added += delta.added;
        acc.removed += delta.removed;
        acc.seen = acc.seen || delta.seen;
        return acc;
      },
      { added: 0, removed: 0, seen: false }
    );
    return compactParts([`${isDryRun ? 'Checked' : 'Updated'} ${changed.length} Files`, formatLineDelta(totals)]);
  }

  const target = parsedArgs.path ?? parsedArgs.file ?? parsedArgs.file_path ?? '';
  if (target) return `${isDryRun ? 'Checked' : 'Updated'} ${displayToolPath(target)}`;
  return null;
}

export function textBetweenTag(text, tag) {
  const re = new RegExp(`<${tag}[^>]*>([\\s\\S]*?)<\\/${tag}>`, 'i');
  const match = re.exec(String(text ?? ''));
  return match ? match[1].trim() : '';
}

function stripInlineMarkdown(value) {
  return (
    String(value ?? '')
      .replace(/^\s{0,3}(?:#{1,6}\s+|>\s+|[-*+]\s+|\d+\.\s+)/, '')
      .replace(/\*\*([^*]+)\*\*/g, '$1')
      // `mcp__gmail__send_email` is a name, not bold: emphasis opens and closes at a word edge.
      .replace(/(?<!\w)__([^_]+)__(?!\w)/g, '$1')
      .replace(/(?<!\*)\*(?!\*)([^*]+)\*(?!\*)/g, '$1')
      .replace(/`([^`]+)`/g, '$1')
      .trim()
  );
}

// Envelope field lines (`status: …`, `task_id: …`) that precede or surround a
// real agent answer. One list so both scanners below skip exactly the same set.
const ENVELOPE_FIELD_LINE_RE =
  /^(?:agent task|background task|status|type|target|role|agent|preset|model|effort|fast|limits|session|task-id|task_id|surface|operation|label|exit_code|timed_out|signal|notification|queueDepth|worker|worker_stage|last_progress|silent_for|tool_silent_for|watchdog|queued_followups|diagnostic|started|finished|elapsed|reused|result|message|output|protocol|version):\s*/i;

// Headers that open an envelope block without a colon (`background task`).
const ENVELOPE_HEADER_LINE_RE = /^(?:agent result|background task)\b/i;

// Bracketed control fields such as `[status: completed]` or `[exit: 0]`.
const BRACKETED_FIELD_LINE_RE = /^\[[a-z-]+:\s*[^\]]*\]$/i;

// A line that is only an envelope tag (`<result>`, `</final-answer>`, `<usage …>`).
export const ENVELOPE_TAG_LINE_RE =
  /^<\/?(?:final-answer|task-id|tool-use-id|output-file|result|status|summary|usage|total_tokens|tool_uses|duration_ms|worktree|worktreePath|worktreeBranch)[^>]*>$/i;

// What a task or agent read says to the model in place of a result it already has: no result of the card's.
export const ALREADY_GIVEN_LINE_RE =
  /^\(already given to you; (?:task|agent) read with output:"tail" prints it again\)$/;

function firstAgentResultLine(text) {
  const notification = parseTaskNotification(text);
  if (notification) return firstAgentResultLine(notification.result);
  const finalAnswer = textBetweenTag(text, 'final-answer') || textBetweenTag(text, 'result');
  const raw = finalAnswer || text;
  for (const line of String(raw ?? '').split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    if (ENVELOPE_HEADER_LINE_RE.test(trimmed)) continue;
    if (ENVELOPE_TAG_LINE_RE.test(trimmed)) continue;
    if (ENVELOPE_FIELD_LINE_RE.test(trimmed)) continue;
    if (BRACKETED_FIELD_LINE_RE.test(trimmed)) continue;
    if (ALREADY_GIVEN_LINE_RE.test(trimmed)) continue;
    return truncateSingleLine(trimmed, AGENT_SURFACE_BRIEF_MAX);
  }
  return '';
}

const GENERIC_COUNTED_KEYS = [
  'items',
  'results',
  'resources',
  'templates',
  'providers',
  'schedules',
  'channels',
  'tools',
];

// undefined: the payload says nothing, scan its text instead; null: no summary.
function summarizeGenericJson(parsed, translate) {
  if (Array.isArray(parsed)) return countLabel(translate, parsed.length, 'item');
  if (!parsed || typeof parsed !== 'object') return undefined;
  if (parsed.cwd) return truncateSingleLine(parsed.cwd, AGENT_SURFACE_BRIEF_MAX);
  if (typeof parsed.ok === 'boolean') return parsed.ok ? 'Ok' : translate('Failed', 'Failed');
  for (const key of GENERIC_COUNTED_KEYS) {
    if (Array.isArray(parsed[key]))
      return countLabel(translate, parsed[key].length, (key.slice(0, -1) || 'item').toLowerCase());
  }
  if (firstText(parsed.status, parsed.state)) return null;
  const message = firstText(parsed.result, parsed.message);
  return message ? truncateSingleLine(message, AGENT_SURFACE_BRIEF_MAX) : undefined;
}

function firstGenericResultLine(text, trimmed) {
  return (
    firstAgentResultLine(text) ||
    trimmed
      .split('\n')
      .map((item) => item.trim())
      .find(
        (item) =>
          item &&
          !ENVELOPE_HEADER_LINE_RE.test(item) &&
          !ENVELOPE_FIELD_LINE_RE.test(item) &&
          !BRACKETED_FIELD_LINE_RE.test(item)
      ) ||
    ''
  );
}

function summarizeGenericResult(text, translate = keepOriginal) {
  const trimmed = String(text ?? '').trim();
  if (!trimmed) return null;
  if (/^(?:undefined|null)$/i.test(trimmed)) return null;

  if (/^[[{]/.test(trimmed)) {
    try {
      const summary = summarizeGenericJson(JSON.parse(trimmed), translate);
      if (summary !== undefined) return summary;
    } catch {
      return null;
    }
  }

  const line = firstGenericResultLine(text, trimmed);
  if (!line || line === '{' || line === '[') return null;
  if (/^(ok|done|success|saved|sent|updated|reloaded|connected|enabled|disabled|active|inactive)$/i.test(line)) {
    return titleStatus(line);
  }
  return truncateSingleLine(line, AGENT_SURFACE_BRIEF_MAX);
}

export function extractErrorCause(resultText) {
  const text = String(resultText ?? '').trim();
  if (!text) return '';
  // JSON envelope, bare or after the runtime's "Error: ": prefer explicit error-ish keys.
  const body = text.replace(/^error\s*:\s*/i, '');
  if (body.startsWith('{') || body.startsWith('[')) {
    try {
      const parsed = JSON.parse(body);
      const obj = Array.isArray(parsed) ? parsed[0] : parsed;
      if (obj && typeof obj === 'object') {
        const cause = firstText(
          typeof obj.error === 'string' ? obj.error : obj.error?.message,
          obj.message,
          obj.cause,
          obj.detail,
          obj.reason,
          obj.status
        );
        if (cause) return truncateSingleLine(String(cause), AGENT_SURFACE_BRIEF_MAX);
      }
    } catch {
      /* fall through to text scan */
    }
  }
  const lines = text
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  // A line that only names what failed (`Error: [https://…]`) is not why it failed.
  const statements = lines.filter((l) => !/^(?:error\s*:\s*)?\[[^\]]*\]$/i.test(l));
  // Prefer the first line that looks like an error statement.
  const errorish = statements.find((l) =>
    /\b(error|failed|failure|denied|refused|timed?\s*out|timeout|not\s+found|missing|invalid|cannot|can't|exception|exit\s+(?:code\s+)?[1-9])\b/i.test(
      l
    )
  );
  const picked = errorish || statements[0] || lines[0] || '';
  // The card already says Failed; "Error: " in front of the cause is noise,
  // and so are the parentheses around a "(error: HTTP 500)" note.
  return truncateSingleLine(
    stripInlineMarkdown(picked)
      .replace(/^\((.*)\)$/, '$1')
      .replace(/^error\s*:\s*/i, ''),
    AGENT_SURFACE_BRIEF_MAX
  );
}

// ── Per-tool result summarizers ─────────────────────────────────────────────
// Each receives { text, trimmed, args, normalized } and returns a one-liner or
// null when nothing reliable can be derived.

// A listing's rows are paths: only the runtime's own note says there are none.
function summarizeLineCount({ text, trimmed, translate }, { singular, plural }) {
  if (!trimmed || !looksLineOriented(text)) return null;
  if (isEmptyLookupResult(text)) return countLabel(translate, 0, singular, plural);
  const n = countNonEmptyLines(text);
  if (n === 0) return null;
  return countLabel(translate, n, singular, plural);
}

// grep's three result shapes: per-file counts (`path:N`), a bare file list, or
// match rows grouped under `# path` headers with context rows around them.
function summarizeGrepResult(result) {
  const { text, trimmed, args, translate } = result;
  if (!trimmed || !looksLineOriented(text)) return null;
  if (looksLikeZeroResultText(text)) return countLabel(translate, 0, 'match', 'matches');
  const a = parseToolArgs(args);
  const mode = String(a.output_mode ?? a.mode ?? '').toLowerCase();
  const rows = text
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith('[') && !line.startsWith('…'));
  if (mode === 'count') {
    let matches = 0;
    let files = 0;
    for (const row of rows) {
      const count = /(?:^|:)(\d+)$/.exec(row);
      if (!count) continue;
      matches += Number(count[1]);
      files += 1;
    }
    if (files === 0) return null;
    const files_ = countLabel(translate, files, 'file');
    return `${countLabel(translate, matches, 'match', 'matches')} in ${files_}`;
  }
  if (mode === 'files' || mode === 'files_with_matches') {
    return countLabel(translate, rows.filter((row) => !row.startsWith('#')).length, 'file');
  }
  const matchRows = rows.filter((row) => !/^(?:#|--$)/.test(row) && !/^(?:\d+|[^\s:]+?-\d+)-/.test(row));
  return matchRows.length ? countLabel(translate, matchRows.length, 'match', 'matches') : null;
}

function summarizeReadResult({ text, trimmed, translate }) {
  if (/^\[image:/i.test(trimmed)) return translate('Image', 'Image');
  if (!trimmed) return null;
  if (trimmed.startsWith('(no lines in range')) return countLabel(translate, 0, 'line');
  const n = text.split('\n').filter((line, i, lines) => !isViewHeader(line) || replacesBatchHeader(lines, i)).length;
  return countLabel(translate, n, 'line');
}

function summarizePatchResult({ text, args }) {
  const updateSummary = summarizeUpdateResult(text, args);
  if (updateSummary) return updateSummary;
  // Prefer explicit additions/removals hints if the result text states them.
  const add = /(\d+)\s+addition/i.exec(text);
  const rem = /(\d+)\s+removal/i.exec(text);
  if (add || rem) {
    const a = add ? Number(add[1]) : 0;
    const r = rem ? Number(rem[1]) : 0;
    return `+${a} -${r}`;
  }
  // Else count unified-diff style +/- lines (ignore +++/--- file headers).
  let a = 0;
  let r = 0;
  for (const line of text.split('\n')) {
    if (/^\+\+\+|^---/.test(line)) continue;
    if (/^\+/.test(line)) a += 1;
    else if (/^-/.test(line)) r += 1;
  }
  if (a > 0 || r > 0) return `+${a} -${r}`;
  return null;
}

// An `edit` update shows its diff instead; only a delete or move reads its outcome line (`Deleted a`, `Moved a → b`).
function summarizeEditResult({ text, args }) {
  const op = String(parseToolArgs(args).op ?? '').toLowerCase();
  if (op !== 'delete' && op !== 'move') return null;
  const line = String(text ?? '')
    .trim()
    .split('\n')[0];
  return parseUpdateSummary(line) ? line : null;
}

function summarizeShellResult({ text, trimmed, translate }) {
  if (!trimmed) return noOutput(translate);
  const job = /^\[(?:task_id|job):\s*([^\]]+)\]/im.exec(text);
  const status = /^\[status:\s*([^\]]+)\]/im.exec(text);
  const exit = /^\[exit(?:\s+code)?:\s*([^\]]+)\]/im.exec(text);
  if (job || status || exit) {
    let statusText = '';
    if (status) statusText = localizeStatus(status[1], translate);
    return compactParts([job ? job[1] : '', statusText, exit ? exitLabel(translate, exit[1]) : '']);
  }
  const lines = trimmed
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
  // A background-task block opens with envelope fields; they are not output.
  if (/^background task$/i.test(lines[0] ?? '')) {
    // The header block ends at the first blank line; what follows is output.
    const output = trimmed
      .split(/\r?\n\s*\r?\n/)
      .slice(1)
      .join('\n')
      .split('\n')
      .map((line) => line.trim())
      // `[stdout]` / `[stderr]` label a stream; they are never the outcome.
      .find((line) => line && !/^\[(?:stdout|stderr)(?: preview)?\]$/.test(line));
    return output ? truncateSingleLine(output, AGENT_SURFACE_BRIEF_MAX) : null;
  }
  return truncateSingleLine(lines[0], AGENT_SURFACE_BRIEF_MAX);
}

function summarizeGitResult({ text, trimmed, translate }) {
  const exit = gitResultExitCode(text);
  if (exit !== null) return exitLabel(translate, exit);
  const error = gitResultError(text);
  if (error) return truncateSingleLine(error, AGENT_SURFACE_BRIEF_MAX);
  if (!trimmed) return noOutput(translate);
  // Old transcript rows may still contain the previous result envelope.
  if (trimmed.startsWith('{')) {
    try {
      const stored = JSON.parse(trimmed);
      if (typeof stored.ok === 'boolean') return summarizeGenericResult(text, translate);
    } catch {}
  }
  const firstLine = text.split('\n').find((line) => line.trim() && !/^## .*git(?:\.exe)?(?:\s|$)/i.test(line));
  return firstLine ? truncateSingleLine(firstLine, AGENT_SURFACE_BRIEF_MAX) : noOutput(translate);
}

// A refusal says why, or what the user is asked to decide.
function summarizeWorktreeResult(result) {
  const refusal = worktreeRefusal(result.text);
  return refusal?.error ? truncateSingleLine(refusal.error, AGENT_SURFACE_BRIEF_MAX) : summarizeGitResult(result);
}

function summarizeCodeGraphResult({ text, translate }) {
  const match = /(\d+)\s+(references|definitions|symbols|callers|callees|results|matches)/i.exec(text);
  if (match) {
    const noun = String(match[2]).toLowerCase();
    return translate(COUNT_KEYS.get(noun), `${match[1]} ${noun}`, { count: Number(match[1]) });
  }
  if (looksLikeZeroResultText(text)) return translate('No results', 'No results');
  return null;
}

function summarizeFetchResult({ text }) {
  // Status: require a status-like context (HTTP NNN, "Status: NNN",
  // or "NNN OK"/"NNN Not Found") rather than any bare 3-digit number.
  const status =
    /(?:HTTP[\s/]*\d?\.?\d?\s*|status[:\s]+)([1-5]\d{2})\b/i.exec(text) ||
    /\b([1-5]\d{2})\s+(?:OK|Not\s+Found|Forbidden|Moved|Found|Created|No\s+Content|Bad\s+Request|Unauthorized|Internal)/.exec(
      text
    );
  const size = /\b(\d+(?:\.\d+)?\s?(?:[KMGT]?B|bytes))\b/i.exec(text);
  if (size && status) return `${size[1]} · HTTP ${status[1]}`;
  if (size) return size[1];
  if (status) return `HTTP ${status[1]}`;
  return null;
}

function summarizeSearchResult({ text, trimmed, translate }) {
  const match = /(\d+)\s+results?/i.exec(text);
  if (match) return countLabel(translate, Number(match[1]), 'result');
  return trimmed ? firstAgentResultLine(text) || null : null;
}

function summarizeMemoryResult({ text, trimmed, translate }) {
  if (!trimmed || trimmed === '(no results)' || looksLikeZeroResultText(text)) {
    return translate('No results', 'No Results');
  }
  let n = 0;
  for (const line of text.split('\n')) {
    if (/#\d+\s*$/.test(line)) n += 1;
  }
  if (n > 0) return countLabel(translate, n, 'Memory', 'Memories');
  return summarizeGenericResult(text, translate);
}

function summarizeSkillResult({ text, trimmed, args, normalized, translate }) {
  const parsedArgs = parseToolArgs(args);
  const target = firstText(parsedArgs.name, parsedArgs.skill, parsedArgs.skill_name);
  if (normalized === 'skills_list') {
    const count = /(\d+)\s+skills?/i.exec(text);
    if (count) return countLabel(translate, Number(count[1]) || 0, 'skill');
    const lines = countNonEmptyLines(text);
    return lines > 0 ? countLabel(translate, lines, 'skill') : null;
  }
  if (target) {
    const verb = normalized === 'skill' || normalized === 'skill_view' ? 'Loaded' : 'Used';
    const name = truncateToolText(target, 80);
    return translate(`${verb} {{name}}`, `${verb} ${name}`, { name });
  }
  return trimmed ? firstAgentResultLine(text) || null : null;
}

// Status-check (list/status) envelopes start with "agents: N" / "tasks: M" (or
// "(no agents or tasks)") and collapse to a tight count summary instead of
// leaking the raw "agents: 3 …" worker dump into the card.
function summarizeAgentCounts(text, translate = keepOriginal) {
  const none = () => translate('No agents or tasks', 'No agents or tasks');
  if (/^\(no agents or tasks\)$/im.test(text)) return none();
  const agentsCount = /^agents:\s*(\d+)/im.exec(text);
  const tasksCount = /^tasks:\s*(\d+)/im.exec(text);
  if (!agentsCount && !tasksCount) return null;
  const a = agentsCount ? Number(agentsCount[1]) : 0;
  const t = tasksCount ? Number(tasksCount[1]) : 0;
  const parts = [];
  if (agentsCount) parts.push(countLabel(translate, a, 'agent'));
  if (tasksCount && t > 0) parts.push(countLabel(translate, t, 'task'));
  return compactParts(parts) || none();
}

// "Shell task completed (exit 0): npm test": the status word and the exit are
// UI; the command after the colon is the user's own text.
function localizeShellSummary(summary, translate) {
  const match = /^Shell task (was cancelled|[a-z_]+)(?:: (.*?))? \(exit ([^)]+)\)(?:: ([\s\S]*))?$/.exec(summary ?? '');
  if (!match) return summary;
  const [, word, error, code, command] = match;
  const status = localizeStatus(word === 'was cancelled' ? 'cancelled' : word, translate);
  const head = translate('Shell task {{status}} (exit {{code}})', `Shell task ${word} (exit ${code})`, {
    status,
    code,
  });
  const withError = error ? `${head}: ${error}` : head;
  return command ? `${withError}: ${command}` : withError;
}

function summarizeAgentResult({ text, trimmed, translate }) {
  const counts = summarizeAgentCounts(text, translate);
  if (counts) return counts;
  // A cancel call answers with the one word; a task list opens with its total;
  // a read of a live job says it has no new lines yet.
  if (BARE_CANCELLED_RE.test(trimmed)) return translate('Cancelled', trimmed, {});
  const listed = /^background tasks:\s*(\d+)\s*$/im.exec(trimmed);
  if (listed && trimmed.startsWith('background tasks:')) {
    return translate('Background tasks: {{count}}', `background tasks: ${listed[1]}`, { count: Number(listed[1]) });
  }
  if (/^Job still running;\s*\d+ new lines?\.?$/i.test(trimmed)) return translate('Running', 'Running', {});
  const answerLine = firstAgentResultLine(text);
  // Agent/task result cards show only a one-liner; full report via ctrl+o.
  if (answerLine) return truncateSingleLine(stripInlineMarkdown(answerLine), AGENT_SURFACE_BRIEF_MAX);
  return null;
}

const summarizeGeneric = ({ text, translate }) => summarizeGenericResult(text, translate);

const summarizeAskUserResult = ({ text, translate }) => {
  // A composer message answered: `User replied in chat: "<json>". ` then the
  // picks sentence or only the closing one. Summarized as the reply itself.
  const replied = /^User replied in chat: ("(?:[^"\\]|\\.)*")\. /s.exec(String(text ?? '').trim());
  if (replied) {
    let reply = '';
    try {
      reply = String(JSON.parse(replied[1]));
    } catch {}
    const label = translate('Answered in chat', 'Answered in chat', {});
    return truncateSingleLine(reply ? `${label}: ${reply}` : label, AGENT_SURFACE_BRIEF_MAX);
  }
  const answers =
    /^User has answered your questions:\s*(.*?)(?:\s*You can now continue with these answers in mind\.)?$/s.exec(
      String(text ?? '').trim()
    );
  return truncateSingleLine(answers ? answers[1] : String(text ?? '').trim(), AGENT_SURFACE_BRIEF_MAX) || null;
};

const TOOL_RESULT_SUMMARIZERS = new Map(
  [
    [['ask_user', 'handoff_user'], summarizeAskUserResult],
    [['read', 'view_image', 'read_mcp_resource'], summarizeReadResult],
    [['apply_patch'], summarizePatchResult],
    [['edit'], summarizeEditResult],
    [['grep'], summarizeGrepResult],
    [['media'], ({ args, text }) => mediaResultSummary(parseToolArgs(args), text)],
    [['glob'], (result) => summarizeLineCount(result, { singular: 'file', plural: 'files' })],
    [['find'], (result) => summarizeLineCount(result, { singular: 'candidate', plural: 'candidates' })],
    [['list', 'ls'], (result) => summarizeLineCount(result, { singular: 'entry', plural: 'entries' })],
    [['shell', 'bash', 'bash_session', 'shell_command', 'job_wait'], summarizeShellResult],
    [['git'], summarizeGitResult],
    [['worktree'], summarizeWorktreeResult],
    [['code_graph'], summarizeCodeGraphResult],
    [['web_fetch', 'fetch'], summarizeFetchResult],
    [['search_query', 'image_query', 'web_search', 'web_search_call'], summarizeSearchResult],
    [['recall', 'search_memories', 'memory'], summarizeMemoryResult],
    [
      [
        'remember',
        'save_memory',
        'update_memory',
        'request_user_input',
        'update_plan',
        'cwd', // legacy: old transcripts
        'session',
        'list_mcp_resources',
        'list_mcp_resource_templates',
      ],
      summarizeGeneric,
    ],
    [['skill', 'skill_execute', 'skill_view', 'skills_list', 'use_skill'], summarizeSkillResult],
    [['agent', 'task'], summarizeAgentResult],
  ].flatMap(([names, summarize]) => names.map((name) => [name, summarize]))
);

export function summarizeToolResult(name, args, resultText, isError = false, translate = keepOriginal) {
  const notification = parseTaskNotification(resultText);
  if (notification) {
    if (notification.surface === 'shell' && !(isError && notification.error)) {
      return localizeShellSummary(notification.summary, translate);
    }
    if (isError) return notification.error || notification.summary;
    return summarizeToolResult(name, args, notification.result, false, translate);
  }
  if (toolResultTerminalStatus(resultText) === 'outcome-unknown') {
    return localizeStatus('outcome-unknown', translate);
  }
  if (isError) {
    // Errors surface the extracted cause so the collapsed card answers "why"
    // without ctrl+o, instead of a raw first line or a bare "Failed".
    const cause = extractErrorCause(resultText);
    // A bare status word ("Cancelled") is UI, not the tool's own text.
    return (BARE_STATUS_WORD_RE.test(cause) ? bareStatusWord(cause, translate) : cause) || null;
  }
  const text = String(resultText ?? '');
  const trimmed = text.trim();
  if (/^(?:undefined|null)$/i.test(trimmed)) return null;
  // A cancel action answers the one word when it did its work: the runtime's status, whatever the tool.
  if (BARE_CANCELLED_RE.test(trimmed) && isCancelAction(parseToolArgs(args))) return bareStatusWord(trimmed, translate);
  if (isMcpToolName(name)) return trimmed ? firstAgentResultLine(text) || null : null;
  const normalized = normalizeToolName(name);
  const summarize = TOOL_RESULT_SUMMARIZERS.get(normalized);
  return summarize ? summarize({ text, trimmed, args, normalized, translate }) : null;
}

function truncateAgentSurfaceBrief(value, max = AGENT_SURFACE_BRIEF_MAX) {
  const text = String(value ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!text) return '';
  if (text.length <= max) return text;
  return `${text.slice(0, Math.max(1, max - 1))}\u2026`;
}

// Tight one-liner for an agent/task card: prefer the inbound prompt/message for
// spawn/send, or a stripped first line of the result when a response landed.
export function summarizeAgentSurfaceBrief(name, args, resultText, { isError = false, isResponse = false } = {}) {
  const a = parseToolArgs(args);
  const action = String(a?.type || a?.action || '').toLowerCase();
  const text = String(resultText ?? '').trim();
  // A failed call shows why it failed, not the prompt it was handed.
  if (isError && text) {
    const cause = extractErrorCause(text);
    if (cause) return truncateAgentSurfaceBrief(cause);
  }
  if (isResponse && text) {
    const fromResult = summarizeToolResult(name, args, text, isError);
    if (fromResult) return truncateAgentSurfaceBrief(stripInlineMarkdown(fromResult));
    const line = firstAgentResultLine(text);
    if (line) return truncateAgentSurfaceBrief(stripInlineMarkdown(line));
  }
  const outbound = firstText(a?.prompt, a?.message);
  if (outbound && (action === 'spawn' || action === 'send' || !action)) {
    return truncateAgentSurfaceBrief(outbound);
  }
  if ((action === 'spawn' || action === 'send') && text && !isResponse) {
    const fromResult = summarizeToolResult(name, args, text, isError);
    if (fromResult) return truncateAgentSurfaceBrief(stripInlineMarkdown(fromResult));
  }
  return '';
}

export function isMemorySurface(label) {
  return label === 'Memory';
}
