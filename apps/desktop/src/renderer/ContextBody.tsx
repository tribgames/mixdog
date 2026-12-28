import { type ReactNode, useLayoutEffect, useRef, useState } from 'react';
import { nonNegativeNumber, resolveContextDisplayUsage } from './context-usage';
import { t } from './i18n';
import { record } from './record-utils';
import {
  ContextInspector,
  isCounted,
  rankContextCategories,
  type ContextInspection,
  type ContextRequest,
  type Entry,
} from './ContextInspector';
import {
  conversationHitNote,
  floorNote,
  hitRateNote,
  statsCount,
  statsMoney,
  statsNumber,
  statsPercent,
  statsSpeed,
  statsTokens,
  unpricedTurns,
  usageFloor,
} from './usage-stats-model';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error Shared presentation contract has no separate declaration file.
import { contextMeasurementStats, contextMeasurementLabel } from '../../../../packages/protocol-client/src/rows/context-measurement.mjs';
import { emptyStateHost } from './empty-state-host';
import { agentRouteProvider } from './provider-display';

type Row = Record<string, unknown>;

/** From here a count rounds to 1,000 thousand: it reads in millions. As `ROUNDS_TO_A_MILLION` of `mixdog-js`. */
const ROUNDS_TO_A_MILLION = 999_500;

export function compactTokens(value: unknown): string {
  const number = nonNegativeNumber(value);
  if (number <= 0) return '0';
  if (number >= ROUNDS_TO_A_MILLION) return `${(number / 1_000_000).toFixed(number >= 10_000_000 ? 0 : 1)}m`;
  if (number >= 10_000) return `${Math.round(number / 1_000)}k`;
  if (number >= 1_000) return `${(number / 1_000).toFixed(1)}k`;
  return `${Math.round(number)}`;
}

function contextPercent(value: unknown, total: unknown): number | null {
  const denominator = nonNegativeNumber(total);
  if (!denominator) return null;
  return Math.max(0, Math.min(100, (nonNegativeNumber(value) / denominator) * 100));
}

function tokenBuckets(source: Row, names: string[]): number {
  return names.reduce((sum, name) => sum + nonNegativeNumber(record(source[name]).tokens), 0);
}

/** The headline is measured input. Category estimates stay separate and are
 *  never rescaled to look like provider-measured per-category token counts. */
function contextDisplayUsage(status: unknown, snapshot: unknown) {
  const context = record(status);
  const state = record(snapshot);
  const compaction = record(context.compaction);
  return resolveContextDisplayUsage({
    sessionId: state.sessionId || context.sessionId || (context.contextWindow ? 'context' : ''),
    stats:
      Object.hasOwn(record(state.stats), 'currentContextSource') ||
      Object.hasOwn(record(state.stats), 'currentContextTokens')
        ? state.stats
        : contextMeasurementStats(context),
    autoCompactTokenLimit: state.autoCompactTokenLimit || compaction.triggerTokens,
    displayContextWindow: state.displayContextWindow || context.contextWindow,
    contextTokens: state.contextTokens,
    contextWindow: state.contextWindow || context.effectiveContextWindow || context.contextWindow,
  });
}

/** The session runs on an external agent's route, which keeps its own context. */
export function isAgentSession(snapshot: unknown): boolean {
  return agentRouteProvider(String(record(snapshot).provider || ''));
}

/** What a reading is: an agent's report is the prompt and output of its last model call, not an input. */
function readingLabel(source: string, agent: boolean): string {
  return t(agent && source === 'last_api_request' ? 'Last call, prompt and output' : contextMeasurementLabel(source));
}

/** The reading on one line: what it is, then used / window and the share. */
export function ContextReading({ status, snapshot }: { status: unknown; snapshot: unknown }) {
  const usage = contextDisplayUsage(status, snapshot);
  return (
    <span className="context-reading">
      <b>{readingLabel(usage.source, isAgentSession(snapshot))}</b>
      <span>
        {usage.used == null ? '—' : compactTokens(usage.used)} / {compactTokens(usage.limit)}
        {usage.percent != null ? ` · ${usage.percent}%` : ''}
      </span>
    </span>
  );
}

/** `floor`: the figure counts only what was reported, and is marked as the lower bound it is. */
type Figure = { label: string; value: string; note?: string; floor?: boolean };

/** Marks the table `data-folded` where nine columns do not hold their own words and figures: how wide those are depends
 *  on the language and the session, which no width in the stylesheet knows. */
function useFoldedColumns() {
  const ref = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const table = ref.current;
    const card = table?.parentElement;
    if (!table || !card) return undefined;
    const last = table.lastElementChild as HTMLElement;
    const fit = () => {
      table.removeAttribute('data-folded');
      // `scrollWidth` leaves out what runs into the table's own padding.
      const end = table.offsetLeft + table.clientWidth - Number.parseFloat(getComputedStyle(table).paddingInlineEnd);
      table.toggleAttribute('data-folded', last.offsetLeft + last.offsetWidth > end + 1);
    };
    fit();
    document.fonts?.addEventListener('loadingdone', fit);
    // The card, whose size no fold changes: observing the table would be a resize loop.
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(fit);
    observer?.observe(card);
    return () => {
      observer?.disconnect();
      document.fonts?.removeEventListener('loadingdone', fit);
    };
  });
  return ref;
}

/** What this session has spent from its first request, compactions included,
 *  in the statistics surface's terms: a table of nine figures in three groups
 *  (the conversation, its tokens, its cache), every one always in its place. */
function SessionUsageFooter({ usage, compactions }: { usage: unknown; compactions: number }) {
  const table = useFoldedColumns();
  const totals = record(usage);
  if (!(statsNumber(totals.turns) > 0)) return null;
  const floor = usageFloor(totals);
  const marked = (label: string, value: string, isFloor = floor): Figure =>
    isFloor && value !== '—' ? { label, value, note: floorNote(), floor: true } : { label, value };
  const hit = statsPercent(totals.cacheHitRate);
  const costFloor = floor || unpricedTurns(totals) > 0;
  // A floor of nothing is no figure, as for the tokens.
  const cost = costFloor && !(statsNumber(totals.costUsd) > 0) ? '—' : statsMoney(totals);
  const speed = statsSpeed(totals.outputTokensPerSecond);
  const groups: [string, Figure[]][] = [
    [
      'conversation',
      [
        marked(t('API value'), cost, costFloor),
        { label: t('Turns'), value: statsCount(totals.turns) },
        { label: t('Compactions'), value: statsCount(compactions) },
      ],
    ],
    [
      'tokens',
      [
        marked(t('Input'), statsTokens(totals.input, floor)),
        marked(t('Output'), statsTokens(totals.output, floor)),
        { label: t('Speed'), value: speed === '—' ? speed : `${speed} tok/s` },
      ],
    ],
    [
      'cache',
      [
        marked(t('Cache read'), statsTokens(totals.cacheRead, floor)),
        marked(t('Cache write'), statsTokens(totals.cacheWrite, floor)),
        {
          label: t('Cache hit rate'),
          value: hit,
          note: hit === '—' ? undefined : floor ? hitRateNote() : conversationHitNote(totals),
        },
      ],
    ],
  ];
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the footer keeps its tag; the label names the session usage summary
    <footer ref={table} className="context-session-usage" aria-label={t('Session usage')}>
      {groups.map(([group, figures]) => (
        <dl key={group}>
          {figures.map(({ label, value, note, floor: isFloor }) => (
            <div key={label} title={note}>
              <dt>{label}</dt>
              <dd>
                {isFloor && <small>≥ </small>}
                {value}
              </dd>
            </div>
          ))}
        </dl>
      ))}
    </footer>
  );
}

type EstimatedCategory = { key: string; label: string; tokens: number };
/** `estimated`: the figure shown is no real count. */
type ShownCategory = EstimatedCategory & { estimated: boolean };
/** `counted`: how many of the tokens are a real count. */
type MixCategory = ShownCategory & { counted: number };

/** The categories as the core files and counts them; a core that states no composition leaves them all estimates. */
function composedCategories(composition: unknown, estimated: EstimatedCategory[]): MixCategory[] {
  const rows = new Map(Array.isArray(composition) ? composition.map((row) => [record(row).key, record(row)]) : []);
  return estimated.map((category) => {
    const row = rows.get(category.key);
    const tokens = row ? nonNegativeNumber(row.tokens) : category.tokens;
    const counted = Math.min(tokens, nonNegativeNumber(row?.countedTokens));
    return { ...category, tokens, counted, estimated: tokens > counted };
  });
}

function estimatedCategories(semantic: Row, schema: Row, request: Row, agent = false): EstimatedCategory[] {
  return [
    {
      key: 'system',
      label: t('System prompt'),
      tokens: tokenBuckets(semantic, ['system', 'workflow', 'workspace', 'environment', 'other']),
    },
    {
      key: 'tools',
      label: t('System tools'),
      tokens:
        tokenBuckets(schema, ['code', 'web', 'mutation', 'channels', 'setup', 'other', 'control', 'session']) +
        // External agent sessions do not send provider HTTP requests from Mixdog.
        (agent ? 0 : nonNegativeNumber(request.requestOverheadTokens)),
    },
    { key: 'mcp', label: t('MCP tools'), tokens: tokenBuckets(schema, ['mcp']) },
    { key: 'agents', label: t('Custom agents'), tokens: tokenBuckets(schema, ['agents']) },
    {
      key: 'memory',
      label: t('Memory files'),
      tokens: tokenBuckets(semantic, ['memory']) + tokenBuckets(schema, ['memory']),
    },
    { key: 'skills', label: t('Skills'), tokens: tokenBuckets(schema, ['skills']) },
    { key: 'messages', label: t('Messages'), tokens: tokenBuckets(semantic, ['chat', 'assistant', 'toolResults']) },
    { key: 'reasoning', label: t('Reasoning tokens'), tokens: tokenBuckets(semantic, ['reasoning']) },
  ];
}

/** `total` divided among the items in their estimated proportions, in whole tokens that add up to it. */
function dividedAmong<T extends { tokens: number }>(estimated: T[], total: number, categorized: number): T[] {
  const exact = estimated.map((category) => (nonNegativeNumber(category.tokens) / categorized) * total);
  const whole = exact.map(Math.floor);
  let left = Math.round(total) - whole.reduce((sum, tokens) => sum + tokens, 0);
  const byFraction = exact.map((tokens, index) => ({ index, fraction: tokens - whole[index] }));
  for (const { index } of byFraction.sort((a, b) => b.fraction - a.fraction)) {
    if (left <= 0) break;
    whole[index] += 1;
    left -= 1;
  }
  return estimated.map((category, index) => ({ ...category, tokens: whole[index] }));
}

/** `sizes` as they sum to `total` below their own sum: the excess comes off the largest, and off the next as well once the
 *  largest is level with it. As `off_the_largest` of the core. */
function offTheLargest(sizes: number[], total: number): number[] {
  const order = sizes.map((_, index) => index).sort((a, b) => sizes[b] - sizes[a]);
  const left = [...sizes];
  let smaller = sizes.reduce((sum, size) => sum + size, 0);
  for (let level = 1; level <= order.length; level += 1) {
    smaller -= sizes[order[level - 1]];
    if ((total - smaller) / level < (sizes[order[level]] ?? 0)) continue;
    const even = order.slice(0, level).map(() => ({ tokens: 1 }));
    for (const [at, { tokens }] of dividedAmong(even, total - smaller, level).entries()) left[order[at]] = tokens;
    break;
  }
  return left;
}

type Part = { tokens: number; estimatedTokens?: number; tokenSource?: string };

/** `rows` as shares of `total`. A count is an estimate from there on when its shown figure tells. */
function sharesOf<T extends Part>(rows: T[], total: number): T[] {
  const size = tokenTotal(rows);
  if (!size || size === total) return rows;
  return dividedAmong(rows, total, size).map((share, index) => {
    const row = rows[index];
    const told = isCounted(row) && compactTokens(share.tokens) !== compactTokens(row.tokens);
    return {
      ...share,
      estimatedTokens: row.estimatedTokens ?? row.tokens,
      tokenSource: told ? undefined : row.tokenSource,
    };
  });
}

/** `rows` without what they hold beyond `total`: it comes off the largest of them, those that are `together` being one
 *  part. Within that part the estimates are one again, so counts stay beside estimates that can carry it. */
function withoutExcess<T extends Part>(rows: T[], total: number, together: (row: T) => boolean): T[] {
  const parts = [rows.filter(together), ...rows.filter((row) => !together(row)).map((row) => [row])];
  const left = offTheLargest(parts.map(tokenTotal), total);
  const placed = new Map<T, T>();
  for (const [at, part] of parts.entries()) {
    if (left[at] === tokenTotal(part)) continue;
    const mixed = part.length > 1 && part.some(isCounted);
    const now = mixed ? withoutExcess(part, left[at], (row) => !isCounted(row)) : sharesOf(part, left[at]);
    for (const [index, row] of part.entries()) placed.set(row, now[index]);
  }
  return rows.map((row) => placed.get(row) ?? row);
}

type Categories = ContextInspection['categories'];

/** `inspection` with `categories` in place of the ones of their keys, and the entries of each changed one adding up to it. */
function withCategories(inspection: ContextInspection, categories: Categories): ContextInspection {
  const placed = new Map(categories.map((category) => [category.key, category]));
  const entries = new Map<Entry, Entry>();
  for (const category of categories) {
    if (inspection.categories.includes(category)) continue;
    const own = inspection.entries.filter((entry) => entry.category === category.key && !entry.pending);
    const now =
      tokenTotal(own) > category.tokens
        ? withoutExcess(own, category.tokens, (entry) => !isCounted(entry))
        : sharesOf(own, category.tokens);
    for (const [at, entry] of now.entries()) entries.set(own[at], entry);
  }
  const all = inspection.categories.map((category) => placed.get(category.key) ?? category);
  return {
    ...inspection,
    categories: all,
    entries: inspection.entries.map((entry) => entries.get(entry) ?? entry),
    estimatedTokens: tokenTotal(all),
  };
}

/** The kinds a running turn adds to with each request. */
const TURN_KEYS = new Set(['assistant', 'reasoning', 'toolResults']);

/** The inspection for a larger reading taken after its own (`calibration.measuredTokens`), whose breakdown is still to
 *  come. What was added is the turn's, of which kind is not known yet: the turn's kinds grow alike, counted or not, and
 *  what was sent before stays. Before the first reply there is none of them, and what was added stays unattributed. */
function inspectionGrown(inspection: ContextInspection, used: number): ContextInspection {
  const read = inspection.calibration?.measuredTokens;
  if (!read || used <= read) return inspection;
  const turn = inspection.categories.filter((category) => TURN_KEYS.has(category.key));
  return withCategories(inspection, sharesOf(turn, tokenTotal(turn) + used - read));
}

/** The inspection within the provider's measured total: the excess of parts taken to weigh more than it comes off the
 *  largest, as the core does it, categories and their entries alike. In a reading after the inspection's own it is the
 *  conversation that changed, one part here. What the total holds beyond the parts stays unattributed. */
function inspectionWithin(inspection: ContextInspection, used: number): ContextInspection {
  const categories = inspection.categories.filter((category) => category.key !== 'host');
  if (tokenTotal(categories) <= used) return inspection;
  const later = (inspection.calibration?.measuredTokens ?? used) !== used;
  const together = (category: Categories[number]) => (later ? !STANDING_KEYS.has(category.key) : !isCounted(category));
  return withCategories({ ...inspection, categories }, withoutExcess(categories, used, together));
}

/** What a compaction left the window holding (`usedSource: post_compact`), until a request measures it. */
export function postCompactTokens(status: unknown): number | null {
  const context = record(status);
  const tokens = Number(context.usedTokens);
  return context.usedSource === 'post_compact' && tokens > 0 ? tokens : null;
}

/** The inspection of `status` as every surface lists it: within `used`, and of an agent's session what that sent. */
function shownInspection(status: unknown, used: number | null, agent: boolean): ContextInspection | undefined {
  const inspection = record(status).inspection as ContextInspection | undefined;
  if (inspection && agent) return reconcileAgentInspection(inspection, used);
  return inspection && used !== null ? inspectionWithin(inspectionGrown(inspection, used), used) : inspection;
}

/** `used` divided beside the counted parts, which stay as they are: the estimates say only how the rest divides. Of a
 *  measured total, a lone estimate is what the counts leave, a real figure too. What the parts hold beyond the total comes
 *  off the largest: the estimates together, or a category's count, an estimate then when its shown figure tells. */
function dividedBesideCounts(
  categories: MixCategory[],
  used: number,
  categorized: number,
  measured: boolean
): MixCategory[] {
  const counted = categories.reduce((sum, category) => sum + category.counted, 0);
  let open = categories.map((category) => ({ ...category, tokens: category.tokens - category.counted }));
  if (categorized > used) {
    const [rest, ...counts] = offTheLargest(
      [tokenTotal(open), ...categories.map((category) => category.counted)],
      used
    );
    return dividedAmong(open, rest, tokenTotal(open) || 1).map((category, index) => ({
      ...category,
      tokens: category.tokens + counts[index],
      estimated: open[index].tokens > 0 || compactTokens(counts[index]) !== compactTokens(category.counted),
    }));
  }
  if (!tokenTotal(open)) open = open.map((category) => ({ ...category, tokens: category.key === 'messages' ? 1 : 0 }));
  const alone = measured && counted > 0 && open.filter((category) => category.tokens > 0).length === 1;
  return dividedAmong(open, used - counted, tokenTotal(open)).map((category, index) => ({
    ...category,
    tokens: category.tokens + category.counted,
    estimated: open[index].tokens > 0 && !alone,
  }));
}

const STANDING_KEYS = new Set(['system', 'tools', 'mcp', 'agents', 'memory', 'skills']);

function tokenTotal(rows: readonly { tokens: number }[]): number {
  return rows.reduce((sum, row) => sum + nonNegativeNumber(row.tokens), 0);
}

function zeroed<T extends { tokens: number }>(rows: T[]): T[] {
  return rows.map((row) => ({ ...row, tokens: 0 }));
}

/** `used` divided after an external agent compacted its own history below the local estimate: standing inputs keep
 *  their sizes and the conversation divides what is left; standing inputs above `used` alone divide all of it. */
function dividedAfterAgentCompaction<T extends { key: string; tokens: number }>(categories: T[], used: number): T[] {
  const standing = categories.filter((category) => STANDING_KEYS.has(category.key));
  const conversation = categories.filter((category) => !STANDING_KEYS.has(category.key));
  const standingTotal = tokenTotal(standing);
  const conversationTotal = tokenTotal(conversation);
  if (standingTotal <= used) {
    const budget = used - standingTotal;
    return [
      ...standing.map((category) => ({ ...category, tokens: nonNegativeNumber(category.tokens) })),
      ...(conversationTotal > 0 && budget > 0
        ? dividedAmong(conversation, budget, conversationTotal)
        : zeroed(conversation)),
    ];
  }
  return [
    ...(standingTotal > 0 && used > 0 ? dividedAmong(standing, used, standingTotal) : zeroed(standing)),
    ...zeroed(conversation),
  ];
}

/** Reconcile a local context inspection against an external agent's reported
 *  usage so the inspector omits provider HTTP overhead and never overflows a
 *  smaller agent-reported window after external compaction. */
function reconcileAgentInspection(rawInspection: ContextInspection, used: number | null): ContextInspection {
  const overheadTokensByCategory = new Map<string, number>();
  const overheadEstimatedByCategory = new Map<string, number>();
  const overheadCountByCategory = new Map<string, number>();
  let removedOverheadTokens = 0;
  const keptEntries = rawInspection.entries.filter((entry) => {
    if (entry.kind !== 'overhead' && entry.group !== 'overhead') return true;
    const tokens = nonNegativeNumber(entry.tokens);
    const estimated = nonNegativeNumber(entry.estimatedTokens ?? entry.tokens);
    removedOverheadTokens += tokens;
    overheadTokensByCategory.set(entry.category, (overheadTokensByCategory.get(entry.category) ?? 0) + tokens);
    overheadEstimatedByCategory.set(entry.category, (overheadEstimatedByCategory.get(entry.category) ?? 0) + estimated);
    overheadCountByCategory.set(entry.category, (overheadCountByCategory.get(entry.category) ?? 0) + 1);
    return false;
  });
  const categories = rawInspection.categories
    .filter((category) => category.key !== 'host')
    .map((category) => {
      const dropTokens = overheadTokensByCategory.get(category.key) ?? 0;
      const dropEstimated = overheadEstimatedByCategory.get(category.key) ?? 0;
      const dropCount = overheadCountByCategory.get(category.key) ?? 0;
      if (!dropTokens && !dropEstimated && !dropCount) return category;
      const nextTokens = Math.max(0, category.tokens - dropTokens);
      const nextEstimated =
        category.estimatedTokens !== undefined ? Math.max(0, category.estimatedTokens - dropEstimated) : undefined;
      return {
        ...category,
        tokens: nextTokens,
        ...(nextEstimated !== undefined ? { estimatedTokens: nextEstimated } : {}),
        count: Math.max(0, category.count - dropCount),
      };
    });
  const categoryTotal = tokenTotal(categories);
  const baseEstimatedTokens =
    categories.length > 0
      ? categoryTotal
      : Math.max(0, nonNegativeNumber(rawInspection.estimatedTokens) - removedOverheadTokens);
  if (used === null) {
    return {
      ...rawInspection,
      categories,
      entries: keptEntries,
      estimatedTokens: Math.round(baseEstimatedTokens),
    };
  }
  const targetUsed = Math.max(0, Math.round(used));
  const gap = targetUsed - Math.round(baseEstimatedTokens);
  if (gap === 0 || (gap > 0 && categoryTotal <= 0)) {
    return {
      ...rawInspection,
      categories,
      entries: keptEntries,
      estimatedTokens: targetUsed,
    };
  }
  const divided =
    gap > 0 ? dividedAmong(categories, targetUsed, categoryTotal) : dividedAfterAgentCompaction(categories, targetUsed);
  const nextTokensByCategory = new Map<string, number>(divided.map((category) => [category.key, category.tokens]));
  const scaledCategories = categories.map((category) => {
    const nextTokens = nextTokensByCategory.get(category.key) ?? 0;
    if (nextTokens === category.tokens) return category;
    return {
      ...category,
      tokens: nextTokens,
      estimatedTokens: category.estimatedTokens ?? category.tokens,
    };
  });
  const scaledCategorySet = new Set(
    scaledCategories
      .filter((category, index) => category.tokens !== categories[index].tokens)
      .map((category) => category.key)
  );
  if (scaledCategorySet.size === 0) {
    return {
      ...rawInspection,
      categories: scaledCategories,
      entries: keptEntries,
      estimatedTokens: targetUsed,
    };
  }
  const entryTokensById = new Map<string, number>();
  for (const key of scaledCategorySet) {
    const budget = nextTokensByCategory.get(key) ?? 0;
    const active = keptEntries.filter(
      (entry) =>
        entry.category === key && !entry.pending && entry.state !== 'deferred' && nonNegativeNumber(entry.tokens) > 0
    );
    const activeTotal = active.reduce((sum, entry) => sum + nonNegativeNumber(entry.tokens), 0);
    if (budget <= 0 || activeTotal <= 0) {
      for (const entry of active) entryTokensById.set(entry.id, 0);
    } else {
      for (const entry of dividedAmong(active, budget, activeTotal)) {
        entryTokensById.set(entry.id, entry.tokens);
      }
    }
  }
  const scaledEntries = keptEntries.map((entry) => {
    const nextTokens = entryTokensById.get(entry.id);
    if (nextTokens === undefined || nextTokens === entry.tokens) return entry;
    return {
      ...entry,
      tokens: nextTokens,
      estimatedTokens: entry.estimatedTokens ?? entry.tokens,
    };
  });
  return {
    ...rawInspection,
    categories: scaledCategories,
    entries: scaledEntries,
    estimatedTokens: targetUsed,
  };
}

/** The composition of a context status: each category's tokens,
 *  their sum, the free space left in a window of `windowTokens`, and the
 *  window the shares are of (never less than what is held). With the
 *  window's total (`used`, itself an estimate where not `measured`) the
 *  counted categories stay as they are and the estimates say only how the
 *  rest of it divides: both normal and external agent sessions use the exact
 *  same category set. When an external agent compacts its own history while
 *  Mixdog's local transcript stays uncompacted (`estimate > used`), standing
 *  inputs keep their sizes while the remaining count divides across local
 *  conversation rows.
 *  A status with an inspection is composed of the categories the context window lists, and what of `used` they do not
 *  cover is `unattributed`. */
export function contextMix(
  status: unknown,
  windowTokens: number,
  used: number | null = null,
  agent = false,
  measured = true
) {
  const inspection = shownInspection(status, used, agent);
  const { categories, categorized } = inspection
    ? listedCategories(inspection)
    : estimatedMix(record(status), used, agent, measured);
  const held = used ?? categorized;
  return {
    inspection,
    categories,
    categorized,
    unattributed: inspection && !agent ? Math.max(0, held - categorized) : 0,
    held,
    free: Math.max(0, windowTokens - held),
    windowTokens: Math.max(windowTokens, held),
  };
}

function listedCategories(inspection: ContextInspection) {
  const categories = inspection.categories
    .filter((category) => category.key !== 'host')
    .map((category): ShownCategory => ({ ...category, label: t(category.label), estimated: !isCounted(category) }));
  return { categories, categorized: tokenTotal(categories) };
}

function estimatedMix(context: Row, used: number | null, agent: boolean, measured: boolean) {
  const request = record(context.request);
  const composed = composedCategories(
    context.composition,
    estimatedCategories(record(record(context.messages).semantic), record(request.toolSchemaBreakdown), request, agent)
  );
  const categorized = tokenTotal(composed);
  let categories: ShownCategory[] = composed;
  if (used !== null && categorized > 0) {
    categories =
      agent && categorized > used
        ? dividedAfterAgentCompaction(composed, used)
        : dividedBesideCounts(composed, used, categorized, measured);
  }
  return { categories, categorized };
}

/** `categories`: ranked, as `rankContextCategories` leaves them. */
function EstimatedMix({ categories, windowTokens }: { categories: EstimatedCategory[]; windowTokens: number }) {
  return (
    <section className="context-mix" aria-labelledby="context-mix-title">
      <h3 id="context-mix-title">{t('Estimated usage by category')}</h3>
      <div className="context-stack-bar" role="img" aria-label={t('Context composition')}>
        {categories.map((category) => (
          <b
            key={category.key}
            data-context-key={category.key}
            style={{ width: `${Math.max(0.75, contextPercent(category.tokens, windowTokens) || 0)}%` }}
          />
        ))}
      </div>
      <div className="context-mix-grid">
        {categories.map((category) => (
          <div className="context-mix-row" key={category.key} data-context-key={category.key}>
            <i aria-hidden="true" />
            <span>{category.label}</span>
            <strong>{compactTokens(category.tokens)}</strong>
          </div>
        ))}
      </div>
    </section>
  );
}

export function ContextBody({
  status,
  snapshot,
  sessionUsage,
  request: inspectRequest,
  loading = false,
  readingInHeader = false,
}: {
  status: unknown;
  snapshot: unknown;
  /** getSessionUsage: the session's lifetime spend from the usage ledger. */
  sessionUsage?: unknown;
  request?: ContextRequest;
  /** The measured breakdown is still in flight. The headline comes from the
   *  gauge's own snapshot, so only the category list waits. */
  loading?: boolean;
  /** The dialog's title bar carries the reading (ContextReading), so the body
   *  opens straight on the bar: one header, not a title over a second
   *  headline. */
  readingInHeader?: boolean;
}) {
  const context = record(status);
  const agent = isAgentSession(snapshot);
  const usage = contextDisplayUsage(status, snapshot);
  const used = usage.used;
  const held = used ?? postCompactTokens(status);
  const windowTokens = usage.limit;
  const usedPercent = contextPercent(used, windowTokens) || 0;
  const label = readingLabel(usage.source, agent);
  const mix = contextMix(status, windowTokens, held, agent, used !== null);
  const { inspection, categorized: categorizedTokens } = mix;
  const measuredCategories = rankContextCategories(mix.categories);
  const measuredCategoryTotal = tokenTotal(measuredCategories);
  const barShare = (tokens: number) => tokens / measuredCategoryTotal;
  const barPercent = (tokens: number) => Math.round(barShare(tokens) * 1000) / 10;
  const measuredBarDescription =
    used != null && measuredCategories.some((category) => category.estimated)
      ? t('Measured total; category colors show estimated proportions.')
      : label;
  const categoryWindowTokens = mix.windowTokens;
  // Without a reading, every category is 0. Say the breakdown is still being
  // measured instead of showing an empty estimate list as fact.
  const measuring = loading && !inspection && categorizedTokens <= 0;
  // The inspector's block map is the picture of the window; the bar stands in where there is none.
  const showsBar = !inspection && !measuring;
  const [entriesOpened, setEntriesOpened] = useState(false);

  let breakdown: ReactNode;
  if (inspection) {
    breakdown = (
      <ContextInspector
        inspection={inspection}
        windowTokens={windowTokens}
        measuredUsage={agent ? null : held}
        request={inspectRequest}
        onOpened={setEntriesOpened}
      />
    );
  } else if (measuring) {
    breakdown = (
      <p className="settings-loading mx-empty-state mx-loading-delayed" ref={emptyStateHost} role="status">
        {t('Loading…')}
      </p>
    );
  } else {
    breakdown = <EstimatedMix categories={measuredCategories} windowTokens={categoryWindowTokens} />;
  }

  return (
    <div className="context-surface-view">
      <div className="context-card">
        {(showsBar || !readingInHeader) && (
          <section className="context-usage-overview" aria-label={t('Context usage')}>
            {!readingInHeader && (
              <div className="context-usage-heading">
                <strong>{label}</strong>
                <span>
                  {used == null ? '—' : compactTokens(used)} / {compactTokens(windowTokens)}
                  {usage.percent != null ? ` · ${usage.percent}%` : ''}
                </span>
              </div>
            )}
            {showsBar && (
              <div
                className="context-main-bar"
                role="img"
                aria-label={
                  usage.percent == null
                    ? measuredBarDescription
                    : `${t('{{percent}}% context used', { percent: usage.percent })} ${measuredBarDescription}`
                }
                title={measuredBarDescription}
              >
                <span style={{ width: `${usedPercent}%` }}>
                  {used != null &&
                    measuredCategoryTotal > 0 &&
                    measuredCategories.map((category) => (
                      <b
                        key={category.key}
                        data-context-key={category.key}
                        style={{ width: `${barShare(category.tokens) * 100}%` }}
                        title={`${category.label} · ${
                          category.estimated
                            ? t('Estimated share: {{percent}}%', { percent: barPercent(category.tokens) })
                            : `${barPercent(category.tokens)}%`
                        }`}
                      />
                    ))}
                </span>
              </div>
            )}
          </section>
        )}
        {breakdown}
        {!entriesOpened && (
          <SessionUsageFooter
            usage={sessionUsage}
            compactions={nonNegativeNumber(record(context.compaction).compactCount)}
          />
        )}
      </div>
    </div>
  );
}
