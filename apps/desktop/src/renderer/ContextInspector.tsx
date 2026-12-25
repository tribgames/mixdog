import { type Dispatch, type ReactNode, type SetStateAction, useEffect, useRef, useState } from 'react';
import { ChevronLeft, ChevronRight, X } from 'lucide-react';
import type { DesktopCapability } from '../shared/contract';
import { t } from './i18n';
import { uiNumber } from './ui-format';
import { record } from './record-utils';
import MarkdownBody from './MarkdownBody';
import { CopyControl } from './transcript-primitives';
// @ts-expect-error Shared context map has no separate declaration file.
import { buildContextMap } from '../../../../packages/protocol-client/src/rows/context-inspection.mjs';
import { emptyStateHost } from './empty-state-host';

/** `provider`: the provider's own count. `tokenizer`: counted with the model's own vocabulary. Anything else, or none, is
 *  an estimate. */
type TokenSource = 'provider' | 'tokenizer' | 'tokenizer_approx' | 'mixed';
type Category = {
  key: string;
  label: string;
  tokens: number;
  estimatedTokens?: number;
  tokenSource?: TokenSource;
  count: number;
};
export type Entry = {
  id: string;
  category: string;
  label: string;
  tokens: number;
  estimatedTokens?: number;
  tokenSource?: TokenSource;
  kind: string;
  group?: string;
  state?: string;
  role?: string;
  ordinal?: number;
  name?: string;
  toolResults?: { name: string; tokens: number }[];
  /** Joined the conversation after the measured request: no figure of the measured total holds it. */
  pending?: boolean;
};
type Calibration = {
  source: 'provider' | 'estimate';
  measuredTokens?: number;
  ratio?: number;
  coveredMessages?: number;
  estimatedTokens?: number;
};
export type ContextInspection = {
  revision: string;
  categories: Category[];
  entries: Entry[];
  estimatedTokens: number;
  calibration?: Calibration;
  /** The core still counts parts of this reading (command-surface-lifecycle.ts asks for them once). */
  counting?: boolean;
};

type RowOrder = <T>(rows: T[], keyOf: (row: T) => string) => T[];

/** Keeps rows where a reading first showed them: figures that arrive for it later move none. */
export function useRowOrder(revision: string): RowOrder {
  const shown = useRef({ revision, places: new Map<string, number>() });
  if (shown.current.revision !== revision) shown.current = { revision, places: new Map() };
  const { places } = shown.current;
  return (rows, keyOf) => {
    for (const row of rows) if (!places.has(keyOf(row))) places.set(keyOf(row), places.size);
    return [...rows].sort((a, b) => (places.get(keyOf(a)) ?? 0) - (places.get(keyOf(b)) ?? 0));
  };
}

const GROUP_LABELS: Record<string, string> = {
  user: 'User',
  assistant: 'Assistant',
  summary: 'Compaction summary',
  instruction: 'Instructions',
  reminder: 'System reminder',
  tool: 'Tool result',
  native: 'Provider built-in',
  active: 'Always sent',
  loaded: 'Loaded on demand',
  deferred: 'Deferred, not counted',
  overhead: 'Request framing',
};
// Groups a category's entries in a fixed reading order: what always costs
// first, what was loaded next, and what costs nothing last.
const GROUP_ORDER = ['native', 'active', 'loaded', 'overhead', 'deferred'];
// Tool names shown on a turn's sub-line before the tail becomes "+N".
const TOOL_SUMMARY_LIMIT = 3;

// A group is either one of the known kinds above or a tool name. Tool names are
// identifiers, so an unknown key is printed as it came — never run through the
// catalog, where a lowercase word could collide with an unrelated phrase.
export function groupLabel(group: string): string {
  return GROUP_LABELS[group] ? t(GROUP_LABELS[group]) : group;
}
export type ContextRequest = (capability: DesktopCapability, args?: unknown[]) => Promise<unknown>;
type Preview = { id: string; text: string; truncated?: boolean; stale?: boolean };

export function contextPreviewMarkdown(text: string, kind?: string): string {
  if (kind !== 'tool') return text;
  // Tool previews already contain indented JSON, including possibly truncated
  // schemas. A longer fence preserves literal backticks in descriptions.
  const fence = '`'.repeat(Math.max(3, ...(text.match(/`+/g) || []).map((run) => run.length + 1)));
  return `${fence}json\n${text}\n${fence}`;
}

export function isCounted(row: { tokenSource?: string }): boolean {
  return row.tokenSource === 'provider' || row.tokenSource === 'tokenizer';
}

/** A count is printed as it is; an estimate carries the approximation mark. */
export function shownTokens(row: { tokens: number; tokenSource?: string }): string {
  return isCounted(row) ? uiNumber(row.tokens) : `≈${uiNumber(row.tokens)}`;
}

/** What an entry takes of the context; one that takes none of what the figures measure has none. */
function entryFigure(entry: Entry): string {
  return entry.pending || entry.state === 'deferred' ? '—' : shownTokens(entry);
}

/** The total of a group's entries, a count only when every entry that costs anything is one. */
function groupFigure(entries: readonly Entry[]): string {
  const rows = entries.filter((entry) => !entry.pending);
  if (!rows.length || rows[0].group === 'deferred') return '—';
  const counted = rows.some(isCounted) && rows.every((row) => row.tokens <= 0 || isCounted(row));
  return shownTokens({ tokens: sumTokens(rows), tokenSource: counted ? 'tokenizer' : undefined });
}

function sumTokens(rows: readonly { tokens: number; pending?: boolean }[]): number {
  return rows.reduce((sum, row) => (row.pending ? sum : sum + row.tokens), 0);
}

const ROLE_LABELS: Record<string, string> = {
  user: 'User',
  assistant: 'Assistant',
  system: 'System',
  tool: 'Tool result',
};

export function toolResultLine(entry: Entry): string {
  const calls = new Map<string, number>();
  for (const row of entry.toolResults || []) calls.set(row.name, (calls.get(row.name) || 0) + 1);
  const ranked = [...calls].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  const line = ranked.slice(0, TOOL_SUMMARY_LIMIT).map(([name, count]) => (count > 1 ? `${name} ×${count}` : name));
  if (ranked.length > TOOL_SUMMARY_LIMIT) line.push(`+${ranked.length - TOOL_SUMMARY_LIMIT}`);
  return line.join(' · ');
}

function entryLabel(entry: Entry): string {
  if (entry.kind === 'attachment') {
    const owner = entry.role ? `${t(ROLE_LABELS[entry.role] || 'Message')} ${entry.ordinal ?? ''}`.trim() : '';
    return owner ? `${owner} · ${entry.label}` : entry.label;
  }
  if (entry.kind === 'message' && entry.role) {
    const role = t(ROLE_LABELS[entry.role] || 'Message');
    return `${role} ${entry.ordinal ?? ''}`.trim() + (entry.name ? ` · ${entry.name}` : '');
  }
  if (entry.kind === 'overhead' || entry.kind === 'reasoning') return t(entry.label);
  return entry.label;
}

function entryPreviewContents({
  preview,
  entry,
  onClose,
}: {
  preview: Preview;
  entry: Entry | undefined;
  onClose(): void;
}) {
  return (
    <>
      <header className="context-detail-bar">
        <button type="button" className="context-detail-icon" onClick={onClose} aria-label={t('Close preview')}>
          <ChevronLeft size={16} />
        </button>
        <h3>{entry ? entryLabel(entry) : ''}</h3>
        <span>{entry ? entryFigure(entry) : ''}</span>
      </header>
      {preview.truncated ? (
        <p className="context-inspector-note context-detail-note">{t('Preview limited to 32,000 characters.')}</p>
      ) : null}
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: a scrollable preview region must be keyboard-focusable to scroll */}
      <div className="context-preview-content markdown" data-scrollable tabIndex={0}>
        <MarkdownBody
          key={preview.id}
          text={contextPreviewMarkdown(preview.text, entry?.kind)}
          copyControl={CopyControl}
        />
      </div>
    </>
  );
}

function groupedEntries(entries: Entry[]): [string, Entry[]][] {
  const groups = new Map<string, Entry[]>();
  for (const entry of entries) {
    const key = entry.group || '';
    const bucket = groups.get(key);
    if (bucket) bucket.push(entry);
    else groups.set(key, [entry]);
  }
  const rank = (key: string) => {
    const index = GROUP_ORDER.indexOf(key);
    return index < 0 ? GROUP_ORDER.length : index;
  };
  return [...groups.entries()].sort(([a, aRows], [b, bRows]) => {
    const byOrder = rank(a) - rank(b);
    if (byOrder) return byOrder;
    return sumTokens(bRows) - sumTokens(aRows);
  });
}

function entryListContents({
  category,
  entries,
  inOrder,
  expanded,
  setExpanded,
  tokenTitle,
  onPreview,
  onClose,
}: {
  category: Category;
  entries: Entry[];
  inOrder: RowOrder;
  expanded: Record<string, boolean>;
  setExpanded: Dispatch<SetStateAction<Record<string, boolean>>>;
  tokenTitle(entry: { tokens: number; estimatedTokens?: number; pending?: boolean }): string | undefined;
  onPreview?(entry: Entry): void;
  onClose(): void;
}) {
  const ordered = inOrder(groupedEntries(entries), ([key]) => `group:${category.key}:${key}`);
  const grouped = ordered.length > 1;
  const row = (entry: Entry) => (
    <button
      type="button"
      key={entry.id}
      disabled={!onPreview}
      onClick={() => onPreview?.(entry)}
      data-state={entry.state}
      title={tokenTitle(entry)}
    >
      <span>
        {entryLabel(entry)}
        {entry.state === 'deferred' ? <small className="context-entry-badge">{t('Deferred')}</small> : null}
        {entry.toolResults?.length ? <small className="context-entry-tools">{toolResultLine(entry)}</small> : null}
      </span>
      <strong>{entryFigure(entry)}</strong>
    </button>
  );
  return (
    <>
      <header className="context-detail-bar">
        <i aria-hidden="true" data-context-key={category.key} />
        <h3>{t(category.label)}</h3>
        <span title={tokenTitle(category)}>
          {t('{{count}} items', { count: category.count })} · {shownTokens(category)}
        </span>
        <button type="button" className="context-detail-icon" onClick={onClose} aria-label={t('Close entries')}>
          <X size={16} />
        </button>
      </header>
      <div className="context-entry-list">
        {!grouped && entries.map(row)}
        {grouped &&
          ordered.map(([key, rows]) => {
            const open = expanded[key] ?? false;
            return (
              <div className="context-entry-group" key={key} data-open={open ? 'true' : undefined}>
                <button
                  type="button"
                  className="context-entry-group-head"
                  aria-expanded={open}
                  onClick={() => setExpanded((current) => ({ ...current, [key]: !open }))}
                >
                  <ChevronRight size={14} aria-hidden="true" />
                  <span>{groupLabel(key)}</span>
                  <small>{t('{{count}} items', { count: rows.length })}</small>
                  <strong>{groupFigure(rows)}</strong>
                </button>
                {open ? rows.map(row) : null}
              </div>
            );
          })}
        {!entries.length && (
          <p className="mx-empty-state" ref={emptyStateHost}>
            {t('No entries.')}
          </p>
        )}
      </div>
    </>
  );
}

function useEntryPreview(inspection: ContextInspection, request: ContextRequest | undefined) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const sequence = useRef(0);
  useEffect(
    () => () => {
      sequence.current += 1;
    },
    []
  );
  const revision = useRef(inspection.revision);
  if (revision.current !== inspection.revision) {
    revision.current = inspection.revision;
    sequence.current += 1;
    if (preview) setPreview(null);
  }
  const closePreview = () => {
    sequence.current += 1;
    setPreview(null);
  };
  const openPreview = async (entry: Entry) => {
    if (!request) return;
    const ticket = ++sequence.current;
    try {
      const result = record(
        await request('contextStatus', [{ inspect: true, entryId: entry.id, revision: inspection.revision }])
      );
      if (ticket !== sequence.current) return;
      const next = record(record(result.inspection).preview);
      setPreview({
        id: entry.id,
        text: next.stale ? t('Context changed. Select the entry again.') : String(next.text || ''),
        stale: next.stale === true,
        truncated: next.truncated === true,
      });
    } catch {
      if (ticket === sequence.current) setPreview({ id: entry.id, text: t('Preview unavailable.') });
    }
  };
  return { preview, openPreview, closePreview };
}

/** Categories with positive token counts, ordered largest first. */
export function rankContextCategories<T extends { tokens: number }>(categories: readonly T[]): T[] {
  return categories.filter((category) => category.tokens > 0).sort((a, b) => b.tokens - a.tokens);
}

export function ContextInspector({
  inspection,
  windowTokens,
  measuredUsage = null,
  request,
}: {
  inspection: ContextInspection;
  windowTokens: number;
  /** The provider-measured usage the header shows, which the categories are within; what exceeds them is listed as
   *  unattributed. */
  measuredUsage?: number | null;
  request?: ContextRequest;
}) {
  const [category, setCategory] = useState('');
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [hovered, setHovered] = useState('');
  const [bubble, setBubble] = useState<{ x: number; y: number; flip: boolean; text: string } | null>(null);
  const { preview, openPreview, closePreview } = useEntryPreview(inspection, request);
  const inOrder = useRowOrder(inspection.revision);
  const rankedCategories = inOrder(
    rankContextCategories(inspection.categories.filter((row) => row.key !== 'host')),
    (row) => `category:${row.key}`
  );
  if (category && !rankedCategories.some((row) => row.key === category)) setCategory('');
  const categorizedTokens = sumTokens(rankedCategories);
  const unattributed = measuredUsage != null && measuredUsage > categorizedTokens;
  const measuredTokens = measuredUsage ?? Math.max(categorizedTokens, inspection.estimatedTokens);
  const uncategorizedTokens = Math.max(0, measuredTokens - categorizedTokens);
  const mapCategories =
    uncategorizedTokens > 0 ? [...rankedCategories, { key: 'used', tokens: uncategorizedTokens }] : rankedCategories;
  const map = buildContextMap(mapCategories, { windowTokens });
  const selectCategory = (key: string) => {
    closePreview();
    setExpanded({});
    setCategory(key);
  };
  const calibration = inspection.calibration;
  const calibrated = calibration?.source === 'provider';
  const tokenTitle = (entry: { tokens: number; estimatedTokens?: number; pending?: boolean }) =>
    entry.estimatedTokens !== undefined && (entry.pending || (calibrated && entry.estimatedTokens !== entry.tokens))
      ? t('Raw estimate: ≈{{tokens}}', { tokens: uiNumber(entry.estimatedTokens) })
      : undefined;
  const entries = inspection.entries.filter((entry) => entry.category === category);
  const freeTokens = Math.max(0, windowTokens - measuredTokens);
  const percentLabel = (tokens: number) =>
    windowTokens > 0 ? `${Math.round((tokens / windowTokens) * 1000) / 10}%` : '';
  // Every block already knows its category, so hovering one can say which
  // share it belongs to and how big that share is — the same numbers as the
  // row in the list.
  const cellKey = (node: EventTarget | null) => (node instanceof HTMLElement ? node.dataset.contextKey || '' : '');
  const cellSummary = (key: string) => {
    if (key === 'free') {
      return [t('Free space'), percentLabel(freeTokens), `≈${uiNumber(freeTokens)}`].filter(Boolean).join(' · ');
    }
    if (key === 'used') {
      return [
        t(unattributed ? 'Unattributed' : 'Used'),
        percentLabel(uncategorizedTokens),
        `≈${uiNumber(uncategorizedTokens)}`,
      ]
        .filter(Boolean)
        .join(' · ');
    }
    const row = rankedCategories.find((item) => item.key === key);
    if (!row) return '';
    return [t(row.label), t('{{count}} items', { count: row.count }), percentLabel(row.tokens), shownTokens(row)]
      .filter(Boolean)
      .join(' · ');
  };
  // Hovering a block answers in place instead
  // of only lighting its run up, so the map can be read without tracking the
  // colour back to a row in the list.
  const trackBubble = (mapNode: HTMLElement, target: EventTarget | null) => {
    const cell = target instanceof HTMLElement ? target : null;
    const key = cell?.dataset.contextKey || '';
    if (!cell || !key) {
      setHovered('');
      setBubble(null);
      return;
    }
    setHovered(key);
    const mapRect = mapNode.getBoundingClientRect();
    const cellRect = cell.getBoundingClientRect();
    const top = cellRect.top - mapRect.top;
    // Keep the bubble inside the map — an edge block would otherwise push it
    // past the dialog — and hang it under the block on the top rows, where
    // there is nothing above to hold it.
    const flip = top <= 28;
    const centre = cellRect.left - mapRect.left + cellRect.width / 2;
    setBubble({
      x: Math.min(Math.max(centre, 80), Math.max(80, mapRect.width - 80)),
      y: flip ? top + cellRect.height : top,
      flip,
      text: cellSummary(key),
    });
  };
  const mapNote = [
    t('Each block represents approximately {{tokens}} tokens.', {
      tokens: uiNumber(Math.ceil(map.blockTokens)),
    }),
    rankedCategories.every(isCounted) ? '' : t('Category estimates are not provider measurements.'),
    map.overflow ? t('Estimated content exceeds the context window.') : '',
  ]
    .filter(Boolean)
    .join(' ');
  const selected = rankedCategories.find((row) => row.key === category);
  const previewEntry = preview ? entries.find((item) => item.id === preview.id) : undefined;
  let detail: ReactNode;
  if (!selected) {
    detail = (
      <div className="context-detail-empty mx-empty-state" ref={emptyStateHost}>
        <p>{t('Select a category to list its entries here.')}</p>
      </div>
    );
  } else {
    detail = (
      <section
        className={preview ? 'context-entry-section context-entry-preview' : 'context-entry-section'}
        aria-label={t('Context entries')}
        aria-live={preview ? 'polite' : undefined}
      >
        {preview
          ? entryPreviewContents({ preview, entry: previewEntry, onClose: closePreview })
          : entryListContents({
              category: selected,
              entries,
              inOrder,
              expanded,
              setExpanded,
              tokenTitle,
              onPreview: request ? (entry) => void openPreview(entry) : undefined,
              onClose: () => selectCategory(''),
            })}
      </section>
    );
  }
  return (
    <section className="context-inspector" aria-label={t('Context inspector')}>
      <aside className="context-inspector-nav">
        {/* The map is one image for assistive tech — the per-block hover copy is
            a pointer affordance, so the native title is gone (it would double
            up with the bubble) and the note rides the label. */}
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: the block map click is a pointer affordance; the same categories are reachable from the keyboard-operable nav list */}
        <div
          className="context-block-map"
          role="img"
          aria-label={`${t('Estimated context composition')}. ${mapNote}`}
          data-hover={hovered ? 'true' : undefined}
          onPointerOver={(event) => trackBubble(event.currentTarget, event.target)}
          onPointerLeave={() => {
            setHovered('');
            setBubble(null);
          }}
          onClick={(event) => {
            const key = cellKey(event.target);
            if (key && key !== 'free' && key !== 'host' && key !== 'used') selectCategory(key);
          }}
        >
          {map.cells.map((key: string, index: number) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: map cells are positional blocks and never reorder
            <i key={index} data-context-key={key} data-muted={hovered && hovered !== key ? 'true' : undefined} />
          ))}
          {bubble && (
            <span
              className="context-block-bubble"
              aria-hidden="true"
              data-flip={bubble.flip ? 'true' : undefined}
              style={{ left: `${bubble.x}px`, top: `${bubble.y}px` }}
            >
              {bubble.text}
            </span>
          )}
        </div>
        <div className="context-mix-list">
          {rankedCategories.map((row) => (
            <button
              type="button"
              className="context-mix-row"
              key={row.key}
              data-context-key={row.key}
              data-hot={hovered === row.key ? 'true' : undefined}
              aria-pressed={category === row.key}
              onClick={() => selectCategory(row.key)}
              aria-label={`${t(row.label)} · ${t('{{count}} items', { count: row.count })} · ${shownTokens(row)}`}
            >
              <i aria-hidden="true" />
              <span>
                {t(row.label)}
                <small>{t('{{count}} items', { count: row.count })}</small>
              </span>
              <em>{percentLabel(row.tokens)}</em>
              <strong title={tokenTitle(row)}>{shownTokens(row)}</strong>
            </button>
          ))}
          {unattributed && uncategorizedTokens > 0 && (
            <div className="context-mix-row" data-context-key="used" data-hot={hovered === 'used' ? 'true' : undefined}>
              <i aria-hidden="true" />
              <span>{t('Unattributed')}</span>
              <em>{percentLabel(uncategorizedTokens)}</em>
              <strong>{`≈${uiNumber(uncategorizedTokens)}`}</strong>
            </div>
          )}
        </div>
      </aside>
      <div className="context-inspector-detail">{detail}</div>
    </section>
  );
}
