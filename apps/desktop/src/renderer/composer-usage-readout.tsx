import { createLucideIcon, DatabaseZap, Gauge, type LucideIcon } from 'lucide-react';
import {
  createContext,
  type CSSProperties,
  type ReactNode,
  type RefObject,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { useCloseComposerPanel } from './composer-island-state';
import { type ComposerPanelTrigger, useComposerPanelTrigger } from './composer-panels/trigger';
import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { useSurfaceActive } from './surface-activity';
import { asRecord } from './text-format';
import { usageMoney } from './usage-format';
import { useStableEvent } from './use-stable-event';

/** Layout placement token provided by enclosing rows (e.g. ComposerModelLine) so
 *  FittedReadout re-fits synchronously in useLayoutEffect when card/row mode flips. */
export const ReadoutLayoutContext = createContext<string>('');

/** In the PC's composer each figure of the readout is an element of its own (composer-layout.ts): the one this readout
 *  is there. Null draws the whole line. */
export const ReadoutPartContext = createContext<keyof ReadoutParts | null>(null);

interface SessionUsageTotals {
  /** Fresh prompt tokens, over the calls whose prompt was measured. */
  input: number;
  cacheRead: number;
  cacheWrite: number;
  /** Output of every call; null on a record saved before the sum existed. */
  output: number | null;
  /** Output of the timed calls (positive output and positive duration). */
  speedOutputTokens: number;
  /** Request time of those calls: request start → end of response. */
  speedMs: number;
}

function count(value: unknown): number {
  const n = Number(value);
  return Number.isFinite(n) && n > 0 ? n : 0;
}

/** The session's cumulative totals (stats.usageReadout), or null before any call landed. */
export function sessionUsageTotals(stats: unknown): SessionUsageTotals | null {
  const totals = asRecord(asRecord(stats)?.usageReadout);
  if (!totals) return null;
  const requestMs = count(totals.requestMs);
  return {
    input: count(totals.input),
    cacheRead: count(totals.cacheRead),
    cacheWrite: count(totals.cacheWrite),
    output: totals.output == null ? null : count(totals.output),
    speedOutputTokens: requestMs > 0 ? count(totals.requestOutputTokens) : count(totals.speedOutputTokens),
    speedMs: requestMs > 0 ? requestMs : count(totals.speedMs),
  };
}

/** Timed output tokens per second of request time; null with no timed call. */
export function outputTokensPerSecond(totals: SessionUsageTotals | null): number | null {
  if (!totals || totals.speedMs <= 0 || totals.speedOutputTokens <= 0) return null;
  return (totals.speedOutputTokens * 1000) / totals.speedMs;
}

/** Cache read over the whole prompt (input + cache read + cache write); null
 *  until the session has any cache read. */
export function cacheHitShare(totals: SessionUsageTotals | null): number | null {
  if (!totals || totals.cacheRead <= 0) return null;
  return totals.cacheRead / (totals.input + totals.cacheRead + totals.cacheWrite);
}

/** Every token the session has used: fresh input, cache read and write, output.
 *  Null when nothing is recorded, or the record predates the output sum. */
export function totalTokens(totals: SessionUsageTotals | null): number | null {
  if (!totals || totals.output === null) return null;
  const sum = totals.input + totals.cacheRead + totals.cacheWrite + totals.output;
  return sum > 0 ? sum : null;
}

const COMPACT_UNITS = ['', 'k', 'M', 'B', 'T'];

/** 842 · 12.3k · 1.2M: one decimal, none when it would be ".0". */
export function formatCompactTokens(value: number): string {
  const last = COMPACT_UNITS.length - 1;
  let scaled = Math.max(0, value);
  let unit = 0;
  while (scaled >= 1000 && unit < last) {
    scaled /= 1000;
    unit += 1;
  }
  if (unit === 0) return String(Math.round(scaled));
  let rounded = Math.round(scaled * 10) / 10;
  if (rounded >= 1000 && unit < last) {
    // 999,950 rounds to "1000k": it is "1M".
    rounded = 1;
    unit += 1;
  }
  return `${rounded}${COMPACT_UNITS[unit]}`;
}

/** The live rate while a turn runs: the output its calls were billed over their request time so far
 *  (`spinner.turnSpeed`), hidden thinking and a tool's arguments counted. What a call streams arrives in bursts behind
 *  its thinking, so its text times nothing; null until a call of the turn reported its usage, and once the turn ends. */
export function liveTokensPerSecond(spinner: unknown): number | null {
  const record = asRecord(spinner);
  if (!record || record.active === false) return null;
  const speed = asRecord(record.turnSpeed);
  const ms = count(speed?.ms);
  const output = count(speed?.outputTokens);
  return ms > 0 && output > 0 ? (output * 1000) / ms : null;
}

function liveSample(spinner: unknown) {
  const record = asRecord(spinner);
  if (!record || record.active === false) return null;
  const speed = asRecord(record.turnSpeed);
  return { outputTokens: speed?.outputTokens, ms: speed?.ms };
}

/** Whether two spinners carry the same live rate, the one part of them liveTokensPerSecond reads. */
export function sameLiveSample(left: unknown, right: unknown): boolean {
  const a = liveSample(left);
  const b = liveSample(right);
  if (!a || !b) return a === b;
  return a.outputTokens === b.outputTokens && a.ms === b.ms;
}

/** What a readout item draws before its value: a lucide icon, a small red
 *  dot (a failure), or nothing. */
type ReadoutIcon = LucideIcon | 'dot' | null;

export interface ReadoutItem {
  icon: ReadoutIcon;
  /** The value shown on the line. */
  text: string;
  /** The full words, as the item's tooltip and accessible name. */
  label: string;
  /** The worded form shown while the line has room (`665.8k tokens`). */
  word: string;
  /** Worded form only: a `·` follows, spaced like the gap after it. */
  separator?: boolean;
  /** The widest `text` / `word` a changing value takes: the line's form is
   *  chosen against these, so a value ticking by never flips it. */
  fit?: { text: string; word: string };
  /** The text whose room the value is drawn in, so that one of as many digits never moves the items beside it. */
  room?: { text: string; word: string };
}

interface ReadoutParts {
  total: ReadoutItem | null;
  speed: ReadoutItem | null;
  hit: ReadoutItem | null;
}

/** 97.8%: a cache-hit share as the readout shows it. */
export function formatHitPercent(share: number): string {
  return `${(share * 100).toFixed(1)}%`;
}

/** The widest total formatCompactTokens draws and the widest share formatHitPercent draws, as the line reserves them. */
const WIDEST_TOKENS = '000.0M';
const WIDEST_PERCENT = '000.0%';

/** One coin, face on: tokens. */
export const Coin = createLucideIcon('coin', [
  ['circle', { cx: '12', cy: '12', r: '9', key: 'rim' }],
  ['path', { d: 'M10.5 9H12v6', key: 'one' }],
  ['path', { d: 'M10.5 15h3', key: 'foot' }],
]);

/** The token-total item (`730.5M tokens`) for an already formatted value;
 *  the composer agents panel's footer shows its total through it too. */
export function tokensReadoutItem(tokens: string): ReadoutItem {
  return {
    icon: Coin,
    text: tokens,
    label: t('Total tokens {{tokens}}', { tokens }),
    word: t('Total {{tokens}} tokens', { tokens, defaultValue: '{{tokens}} tokens' }),
  };
}

/** The usage readout's total, always with its decimal (`40.0k`), so the line stays put as it grows. */
function totalReadoutItem(total: number): ReadoutItem {
  return tokensReadoutItem(formatCompactTokens(total).replace(/^(\d+)(?=[kMBT])/, '$1.0'));
}

/** The cache-hit item (`Cache hit 97.8%`) for an already formatted value. */
export function cacheHitReadoutItem(percent: string): ReadoutItem {
  return {
    icon: DatabaseZap,
    text: percent,
    label: t('Cache hit {{percent}}', { percent }),
    word: t('Cache hit {{percent}}', { percent }),
  };
}

/** The composer line's parts: the total and the share counted at the widest figure they draw, so one growing mid-turn
 *  never tips the line into another form. */
export function composerReadoutParts(usage: SessionUsageTotals | null, liveSpeed: number | null = null): ReadoutParts {
  const parts = usageReadoutParts(usage, liveSpeed);
  const { total, hit } = parts;
  return {
    ...parts,
    total: total && { ...total, fit: { text: WIDEST_TOKENS, word: tokensReadoutItem(WIDEST_TOKENS).word } },
    hit: hit && { ...hit, fit: { text: WIDEST_PERCENT, word: cacheHitReadoutItem(WIDEST_PERCENT).word } },
  };
}

/** The readout's three items, null where there is no data. `liveSpeed` (the running turn's billed output over its calls'
 *  request time) replaces the session speed once a call of the turn is billed, until the turn ends. */
export function usageReadoutParts(usage: SessionUsageTotals | null, liveSpeed: number | null = null): ReadoutParts {
  const total = totalTokens(usage);
  const speed = liveSpeed ?? outputTokensPerSecond(usage);
  const hit = cacheHitShare(usage);
  const speedValue = speed === null ? '' : String(Math.round(speed));
  const speedOf = (digits: number) => ({ text: `${'0'.repeat(digits)}/s`, word: `${'0'.repeat(digits)} tok/s` });
  return {
    total: total === null ? null : totalReadoutItem(total),
    speed: speedValue
      ? {
          icon: Gauge,
          text: `${speedValue}/s`,
          label: t('Output speed {{speed}}', { speed: `${speedValue} tok/s` }),
          word: `${speedValue} tok/s`,
          // Counted at three digits, so switching between live and average rates keeps the line's form; drawn as wide
          // as its own, so the dots beside it stand in the middle.
          fit: speedOf(Math.max(3, speedValue.length)),
          room: speedOf(speedValue.length),
        }
      : null,
    hit: hit === null ? null : cacheHitReadoutItem(formatHitPercent(hit)),
  };
}

/** Parts by how long they survive a narrowing line: tok/s last. */
const KEEP_ORDER = ['speed', 'total', 'hit'];
const DISPLAY_ORDER = ['total', 'speed', 'hit'];

/** The estimated-cost item for an already formatted amount (`$6,216.60`); its `$` marks it, so it carries no icon. */
export function costReadoutItem(cost: string): ReadoutItem {
  const label = t('Island: {{cost}} est. cost', { cost });
  return { icon: null, text: cost, label, word: label };
}

/** The session panel's Usage row: the usage readout's worded line, always
 *  with its cache hit (0.0% until a cache read lands), and the session's
 *  estimated cost after it where the row has the room. The cost is the first
 *  to go: the worded line without it comes before any icon form. */
export function usageWithCostVariants(snapshot: Snapshot, liveSpeed: number | null = null): ReadoutItem[][] {
  const parts = usageReadoutParts(sessionUsageTotals(snapshot.stats), liveSpeed);
  if (parts.total && !parts.hit) parts.hit = cacheHitReadoutItem(formatHitPercent(0));
  const variants = readoutVariants(parts);
  const usd = Number(asRecord(snapshot.stats)?.costUsd);
  if (!variants.length || !Number.isFinite(usd) || usd <= 0) return variants;
  const cost = costReadoutItem(usageMoney(usd));
  const [worded, icons, ...fewer] = variants;
  return [
    [
      ...worded.slice(0, -1),
      { ...worded[worded.length - 1], separator: true },
      // The amount alone: its tooltip names it.
      cost,
    ],
    worded,
    [...icons, cost],
    icons,
    ...fewer,
  ];
}

function pickItems(
  parts: Record<string, ReadoutItem | null>,
  keep: number,
  keepOrder: readonly string[],
  displayOrder: readonly string[]
): ReadoutItem[] {
  const kept = new Set(keepOrder.filter((name) => parts[name]).slice(0, keep));
  return displayOrder.filter((name) => kept.has(name)).map((name) => parts[name] as ReadoutItem);
}

/** "15.6k 48/s 92.0%" as plain text, with only the `keep` items that outlast
 *  the rest (all by default); null when nothing is left. */
export function usageReadoutText(
  usage: SessionUsageTotals | null,
  liveSpeed: number | null = null,
  keep = KEEP_ORDER.length
): string | null {
  const items = pickItems(
    usageReadoutParts(usage, liveSpeed) as unknown as Record<string, ReadoutItem | null>,
    keep,
    KEEP_ORDER,
    DISPLAY_ORDER
  );
  return items.map((item) => item.text).join(' ') || null;
}

/** The readout's variants from the fullest to the barest (one item): the
 *  worded form of every part first (`665.8k tokens · 83 tok/s · …`, items
 *  carrying their separator), then the icon form, dropping parts in priority
 *  order. The routine readout passes its own orders. */
export function readoutVariants(
  parts: object,
  keepOrder: readonly string[] = KEEP_ORDER,
  displayOrder: readonly string[] = DISPLAY_ORDER
): ReadoutItem[][] {
  const record = parts as Record<string, ReadoutItem | null>;
  const present = keepOrder.filter((name) => record[name]).length;
  const variants: ReadoutItem[][] = [];
  for (let keep = present; keep >= 1; keep -= 1) variants.push(pickItems(record, keep, keepOrder, displayOrder));
  if (!variants.length) return variants;
  const full = variants[0];
  const worded = full.map((item, index) => ({
    ...item,
    icon: null,
    text: item.word,
    fit: item.fit && { text: item.fit.word, word: item.fit.word },
    room: item.room && { text: item.room.word, word: item.room.word },
    separator: index < full.length - 1,
  }));
  return [worded, ...variants];
}

/** Index of the fullest variant whose width fits `available`, or -1 when none does. */
export function fittingVariant(widths: number[], available: number): number {
  return widths.findIndex((width) => width <= available);
}

// Item geometry shared with .composer-readout-item in 15-composer.css.
const ICON_WIDTH = 12;
const DOT_WIDTH = 6;
const ICON_GAP = 3;
const ITEM_GAP = 8;

let measureContext: CanvasRenderingContext2D | null | undefined;
let measureFont = '';
/** Canvas text width. Assigning `font` parses the shorthand every time, even
 *  to the value it holds: set once per font, not once per string. */
function measureTextWidth(font: string, text: string): number {
  if (measureContext === undefined) measureContext = document.createElement('canvas').getContext('2d');
  if (!measureContext) return 0;
  if (measureFont !== font) {
    measureContext.font = font;
    measureFont = font;
  }
  return measureContext.measureText(text).width;
}

/** A text width measurer that remembers each text's width; a new font starts it over. */
export function textWidths(): (font: string, text: string) => number {
  const widths = new Map<string, number>();
  let widthsFont = '';
  return (font, text) => {
    if (font !== widthsFont) {
      widths.clear();
      widthsFont = font;
    }
    let width = widths.get(text);
    if (width === undefined) {
      width = measureTextWidth(font, text);
      widths.set(text, width);
    }
    return width;
  };
}

const fitText = (item: ReadoutItem) => item.fit?.text ?? item.room?.text ?? item.text;

function ReadoutMark({ icon: Icon }: { icon: ReadoutItem['icon'] }) {
  if (Icon === 'dot') return <span className="composer-readout-dot" aria-hidden="true" />;
  return Icon ? <Icon size={ICON_WIDTH} aria-hidden="true" /> : null;
}

function ReadoutItems({ items }: { items: ReadoutItem[] }): ReactNode {
  return items.map((item, index) => (
    // biome-ignore lint/suspicious/noArrayIndexKey: the label holds the value, and a value that changes must not mount its item anew
    <span key={index} className="composer-readout-item" role="img" title={item.label} aria-label={item.label}>
      <ReadoutMark icon={item.icon} />
      {item.room ? (
        <span className="composer-readout-steady" data-fit={item.room.text}>
          {item.text}
        </span>
      ) : (
        item.text
      )}
      {item.separator ? (
        <span className="composer-readout-sep" aria-hidden="true">
          ·
        </span>
      ) : null}
    </span>
  ));
}

/** A muted line of icon + value items with no hover card. On a narrow line it
 *  drops items in the variants' order instead of ellipsizing; the readouts
 *  (usage, routines, the agents panel's footer) fit through here. Without
 *  `onClick` it is a plain group named by `title`, not a button. */
export function FittedReadout({
  variants,
  onClick,
  trigger,
  onHidden,
  title,
  className = '',
  gap = ITEM_GAP,
  layoutKey,
}: {
  variants: ReadoutItem[][];
  onClick?(): void;
  /** In place of `onClick`: the panel a press opens. */
  trigger?: ComposerPanelTrigger | null;
  /** Told when not even the barest variant fits. */
  onHidden?(): void;
  title: string;
  className?: string;
  /** The room between items and around a `·`, in px (--readout-gap): a word space where the line is read as text. */
  gap?: number;
  /** Explicit placement or visibility key that forces a synchronous re-fit before paint. */
  layoutKey?: unknown;
}) {
  const ref = useRef<HTMLElement>(null);
  const hides = useStableEvent(() => onHidden?.());
  const textCacheRef = useRef<{ key: string; measure: ReturnType<typeof textWidths> } | null>(null);
  const [shown, setShown] = useState(0);
  const surfaceActive = useSurfaceActive();
  const contextLayoutKey = useContext(ReadoutLayoutContext);
  const key = variants
    .map((items) => items.map((item) => `${item.icon ? 1 : 0}${fitText(item)}`).join('\t'))
    .join('\n');
  // biome-ignore lint/correctness/useExhaustiveDependencies: the variants' texts, row placement and visibility key re-measurement
  useLayoutEffect(() => {
    const button = ref.current;
    const line = button?.parentElement;
    if (!button || !line) {
      // Clear cached widths while absent (e.g. empty variants): its font-load
      // listener is disconnected, so returning with the same texts must re-measure.
      textCacheRef.current = null;
      return undefined;
    }
    // Reuse cached measurements across layout/placement re-fits of the same
    // variant texts, but replace the cache when the texts themselves change
    // so historical token/cost strings are not retained.
    if (textCacheRef.current?.key !== key) textCacheRef.current = { key, measure: textWidths() };
    const computeWidths = () => {
      const textWidth = textCacheRef.current?.measure ?? textWidths();
      if (!textCacheRef.current) textCacheRef.current = { key, measure: textWidth };
      const style = getComputedStyle(button);
      const font = `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
      const padding = Number.parseFloat(style.paddingLeft) + Number.parseFloat(style.paddingRight);
      const itemWidth = (item: ReadoutItem) =>
        textWidth(font, fitText(item)) +
        (item.separator ? gap + textWidth(font, '·') : 0) +
        (item.icon === 'dot' ? DOT_WIDTH + ICON_GAP : item.icon ? ICON_WIDTH + ICON_GAP : 0);
      // The `font` shorthand reads back empty when the element sets other
      // font properties (numeric variants), so the canvas gets its parts.
      const widths = variants.map(
        (items) => items.reduce((sum, item) => sum + itemWidth(item), 0) + gap * (items.length - 1) + padding + 2
      );
      return widths;
    };
    if (!surfaceActive) {
      computeWidths();
      setShown(-1);
      return undefined;
    }
    const measure = () => {
      const lineStyle = getComputedStyle(line);
      const lineWidth = line.clientWidth;
      const siblings = Array.from(line.children).filter((child) => child !== button);
      // Avoid toggling `button.hidden` (two synchronous full-document reflows)
      // unless the readout is visible and the row or a non-sr-only sibling (or its
      // clipped label child, e.g. inside `.composer-model-line-controls`) is
      // actually overflowing/clipped and may have been squeezed by it.
      const isClipped = (el: HTMLElement): boolean => {
        if (el.classList.contains('sr-only')) return false;
        if (el.clientWidth > 1 && el.scrollWidth > el.clientWidth + 1) return true;
        for (const nested of el.children) {
          if (isClipped(nested as HTMLElement)) return true;
        }
        return false;
      };
      const squeezedSibling =
        !button.hidden &&
        siblings.length > 0 &&
        (line.scrollWidth > lineWidth || siblings.some((child) => isClipped(child as HTMLElement)));
      if (squeezedSibling) button.hidden = true;
      let others = 0;
      for (const child of siblings) others += child.getBoundingClientRect().width;
      if (squeezedSibling) button.hidden = false;
      const available =
        lineWidth - Number.parseFloat(lineStyle.paddingLeft) - Number.parseFloat(lineStyle.paddingRight) - others;
      const widths = computeWidths();
      // The room kept between the line and what stands beside it: 8px, or the row's own gap where it is wider (the
      // island panels' foot), so the fitted line and its neighbours share the row.
      const beside = others > 0 ? Math.max(8, Number.parseFloat(lineStyle.columnGap) || 0) : 8;
      const fitting = fittingVariant(widths, available - beside);
      setShown(fitting);
      if (fitting < 0) hides();
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(line);
    const observeSiblings = () => {
      for (const child of Array.from(line.children)) if (child !== button) observer.observe(child);
    };
    observeSiblings();
    // A sibling that appears later (the route label, once its setting is on or
    // the delegation mode arrives) takes room too, though nothing resized yet.
    const siblings = new MutationObserver(() => {
      observeSiblings();
      measure();
    });
    siblings.observe(line, { childList: true });
    // A web font that finishes loading changes the texts' widths, though
    // neither the line nor its items may resize for it: measure afresh.
    const onFontsLoaded = () => {
      textCacheRef.current = { key, measure: textWidths() };
      measure();
    };
    document.fonts?.addEventListener('loadingdone', onFontsLoaded);
    return () => {
      observer.disconnect();
      siblings.disconnect();
      document.fonts?.removeEventListener('loadingdone', onFontsLoaded);
    };
  }, [key, gap, surfaceActive, contextLayoutKey, layoutKey, hides]);
  if (!variants.length) return null;
  const index = shown < 0 ? -1 : Math.min(shown, variants.length - 1);
  const classes = `composer-usage-readout ${className}`.trim();
  const style = gap === ITEM_GAP ? undefined : ({ '--readout-gap': `${gap}px` } as CSSProperties);
  const items = <ReadoutItems items={variants[Math.max(index, 0)]} />;
  if (!onClick && !trigger) {
    return (
      // biome-ignore lint/a11y/useSemanticElements: fieldset default border/padding/margin would change the line.
      <span
        ref={ref as RefObject<HTMLSpanElement>}
        className={classes}
        style={style}
        role="group"
        aria-label={title}
        hidden={index < 0}
      >
        {items}
      </span>
    );
  }
  return (
    <button
      ref={ref as RefObject<HTMLButtonElement>}
      type="button"
      className={classes}
      style={style}
      hidden={index < 0}
      onClick={onClick}
      title={title}
      {...trigger}
    >
      {items}
    </button>
  );
}

/** A readout under the composer. The phone's fits itself into its line; on a PC the zone folds what stands in it, so both
 *  its forms are drawn and the stylesheet shows one: the words, or the barest the variants have. */
export function ComposerReadout({
  variants,
  onClick,
  trigger,
  onHidden,
  title,
}: {
  variants: ReadoutItem[][];
  onClick(): void;
  trigger?: ComposerPanelTrigger | null;
  onHidden?(): void;
  title: string;
}) {
  const inZone = useContext(ReadoutPartContext) !== null;
  if (!inZone) {
    return <FittedReadout variants={variants} onClick={onClick} trigger={trigger} onHidden={onHidden} title={title} />;
  }
  if (!variants.length) return null;
  return (
    <button type="button" className="composer-usage-readout" onClick={onClick} title={title} {...trigger}>
      <span className="composer-words">
        <ReadoutItems items={variants[0]} />
      </span>
      <span className="composer-figures">
        <ReadoutItems items={variants[variants.length - 1]} />
      </span>
    </button>
  );
}

/** The element each part is; the phone's whole line opens as its first. */
const PART_ELEMENTS: Record<keyof ReadoutParts, string> = { total: 'tokens', speed: 'speed', hit: 'cache' };

/** Muted icon + value items; a press opens the usage panel over the island, or the Usage view where there is no island. */
export function ComposerUsageReadout({ snapshot, onOpenUsage }: { snapshot: Snapshot; onOpenUsage(): void }) {
  const part = useContext(ReadoutPartContext);
  const liveSpeed = liveTokensPerSecond(snapshot.spinner);
  const parts = composerReadoutParts(sessionUsageTotals(snapshot.stats), liveSpeed);
  const variants = readoutVariants(part ? { [part]: parts[part] } : parts);
  const element = PART_ELEMENTS[part ?? 'total'];
  const trigger = useComposerPanelTrigger(variants.length > 0 ? element : undefined);
  const closePanel = useCloseComposerPanel();
  return (
    <ComposerReadout
      variants={variants}
      onClick={onOpenUsage}
      trigger={trigger}
      onHidden={() => closePanel([element])}
      title={trigger ? t('Usage') : t('Open usage')}
    />
  );
}
