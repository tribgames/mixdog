import { type RefObject, useLayoutEffect, useMemo } from 'react';
import { flushSync } from 'react-dom';
import { onTypeChange } from './appearance/type-changes';
import {
  evictOldest,
  FIT_EXPAND_MARGIN_PX,
  FOLD_FORMS,
  foldTo,
  layOutFold,
  REST_HEIGHT,
  REST_WIDTH,
  restOnNothing,
  rootFitKey,
  sameFoldFit,
  ZONE_ELEMENT,
} from './composer-island-layout';
import { petIslandReserveFor, subscribePetIslandReserve } from './composer-island-state';
import { fitZone, idleSeparators, separatorKind, type Zone, type ZoneFit, type ZoneMeasure } from './composer-layout';
import { type ComposerView, isPinned } from './composer-surface-layout';
import { frameLaidOut, layoutReader } from './layout-reader';
import { useSurfaceActive } from './surface-activity';

/** The boxes 15-composer-zones.css gives a zone, in px; a separator's own is read with the elements. */
const SPACING = { items: 2, capsules: 7, places: 8 };
/** The room of a capsule's frame around its items; only the island draws one. */
const CAPSULE = 10;
const MEASURES_MAX = 200;
const LAST_STEP = FOLD_FORMS - 1;
const PET_RESERVE = '--island-pet-reserve';
const MEASURING = 'data-measuring';

const ITEM = '.composer-item';
const PENDING = '[data-island-pending]';
/** A capsule of the island, or a place of the other zones: what separators part things in. */
const HOLDER = '[data-capsule]';
const DRAWN_CAPSULE = '.composer-island-capsule:not([data-empty])';

interface Measure {
  widths: Map<string, number[]>;
  fixed: number[];
  /** What stands there besides the layout's elements (isPinned) and shows. */
  pinned: Set<string>;
  spacing: ZoneMeasure['spacing'];
  /** How many of the steps' forms are read, from the words on. */
  forms: number;
}
/** An island in which nothing shows. */
const NOTHING: Pick<Measure, 'widths' | 'pinned'> = { widths: new Map(), pinned: new Set() };
/** Told what a zone hides, whenever it is fitted. */
export type ZoneHidden = (zone: Zone, hidden: readonly string[]) => void;

/** Each content's widths by what decides them (contentKey): a zone drawn again with the same content reads nothing. */
const measures = new Map<string, Measure>();
const commitFits = new Set<() => void>();
/** How many font faces had loaded when `measures` was read. */
let facesRead = 0;

/** Type that landed since, whoever was on screen then, starts the widths over. */
function forgetOtherType(): void {
  let loaded = 0;
  document.fonts?.forEach?.((face) => {
    if (face.status === 'loaded') loaded += 1;
  });
  if (loaded === facesRead) return;
  facesRead = loaded;
  measures.clear();
}

/** Fits the zones fitted with their commit, in the caller's layout effect: a pane whose width changed in this one. The
 *  others are fitted by that frame's layout. */
export function syncZoneFits(): void {
  for (const fit of [...commitFits]) fit();
}

const itemId = (item: Element) => item.getAttribute('data-item') ?? '';
const itemsIn = (zone: Element) => [...zone.querySelectorAll<HTMLElement>(ITEM)];

/** What an item draws, from its first box to its last, in boxes `scale` as large as the layout has them; 0 for one with
 *  nothing to tell. */
function drawnWidth(item: Element, scale: number): number {
  let start = Number.POSITIVE_INFINITY;
  let end = Number.NEGATIVE_INFINITY;
  for (const child of item.children) {
    if (child.getClientRects().length === 0) continue;
    const box = child.getBoundingClientRect();
    start = Math.min(start, box.left);
    end = Math.max(end, box.right);
  }
  return Math.max(0, end - start) / scale || 0;
}

/** A changing value in the room of a wider one (ReadoutItem.room): it moves nothing, so it asks for no fit. */
const steadyValue = (node: Node) =>
  Boolean((node instanceof Element ? node : node.parentElement)?.closest('.composer-readout-steady'));

/** What changes no width of what it stands on, the fit's own marks included. */
const WIDTHLESS_NAMES = 'data-(?:folded|idle|empty)|title|aria-[a-z]+|stroke-dasharray';
const WIDTHLESS = new RegExp(`^(?:${WIDTHLESS_NAMES})$`);
const WIDTHLESS_MARKUP = new RegExp(` (?:${WIDTHLESS_NAMES})="[^"]*"`, 'g');

/** The markup less what lays out to the same width whatever it says, plus the root's attributes. */
function contentKey(content: Element, zone: Zone, scale: number): string {
  const markup = content.innerHTML
    .replace(WIDTHLESS_MARKUP, '')
    .replace(/(class="composer-readout-steady"[^>]*>)[^<]*/g, '$1');
  return `${rootFitKey()}|${zone}|${scale}|${markup}`;
}

function rememberedMeasure(key: string): Measure {
  const known = measures.get(key) ?? {
    widths: new Map(),
    fixed: [],
    pinned: new Set(),
    spacing: { ...SPACING, capsule: 0, line: 0, dot: 0 },
    forms: 0,
  };
  measures.delete(key);
  measures.set(key, known);
  evictOldest(measures, MEASURES_MAX);
  return known;
}

/** One zone of a mounted composer. `content` holds its items; the island's is the pill inside the frame that folds. What it
 *  shows outlasts a time off screen, when it watches nothing. */
class ZoneFitter {
  private readonly zone: Zone;
  private readonly view: ComposerView;
  private readonly onHidden: ZoneHidden | undefined;
  /** Fitted with the commit (useZoneFit), not by the layout of its frame. */
  private readonly withCommit: boolean;
  // A render told of what the zone hides is drawn in the same frame.
  private readonly reader = layoutReader(() => {
    const fit = this.look(false);
    return () => flushSync(fit);
  });
  private readonly rest = layoutReader(() =>
    this.mode() === 'pill' && ![MEASURING, 'data-bare'].some((name) => this.frame.hasAttribute(name))
      ? this.readRest()
      : undefined
  );
  private content!: HTMLElement;
  private frame!: HTMLElement;
  private stage: HTMLElement | null = null;
  private room = 0;
  /** Of the settings page's preview, drawn under a CSS `zoom`: boxes are read in it, the room is not. */
  private scale = 1;
  private shown: ZoneFit | undefined;

  constructor(zone: Zone, view: ComposerView, onHidden: ZoneHidden | undefined, withCommit: boolean) {
    this.zone = zone;
    this.view = view;
    this.onHidden = onHidden;
    this.withCommit = withCommit;
  }

  watch(content: HTMLElement): () => void {
    this.content = content;
    const { zone } = this;
    const island = zone === 'island' ? content.parentElement : null;
    this.frame = island ?? content;
    this.stage = island?.parentElement ?? null;
    forgetOtherType();
    this.reader.observe(this.stage ?? this.content);
    if (this.stage) this.rest.observe(this.content);
    const ask = () => {
      if (!this.fitsNow()) this.reader.again();
    };
    this.fitsNow();
    // Its markup and the type it is drawn in decide its widths (contentKey): no size of what stands in it is watched, which
    // the fit itself changes. Of the line's own attributes none counts: it folds by them.
    const changed = new MutationObserver((records) => {
      const asks = records.some(({ target, type, attributeName }) => {
        if (type === 'attributes' && WIDTHLESS.test(attributeName ?? '')) return false;
        return target === this.content ? this.stage !== null : type === 'attributes' || !steadyValue(target);
      });
      if (asks) ask();
    });
    changed.observe(this.content, { subtree: true, childList: true, characterData: true, attributes: true });
    const slot = this.stage?.parentElement;
    if (slot) changed.observe(slot, { attributeFilter: ['data-presence'] });
    const stopType = onTypeChange(() => {
      forgetOtherType();
      ask();
    });
    const stopReserve = this.stage ? subscribePetIslandReserve(ask) : undefined;
    if (this.withCommit) commitFits.add(ask);
    return () => {
      commitFits.delete(ask);
      stopReserve?.();
      stopType();
      changed.disconnect();
      this.reader.disconnect();
      this.rest.disconnect();
      this.frame.removeAttribute(MEASURING);
    };
  }

  /** Fits where the frame's own layout comes too late for it, and an island with nothing in it, whose slot takes no box to
   *  be told of. Otherwise that layout is what it is fitted from, and words not read yet are laid out to be read there. */
  private fitsNow(): boolean {
    if (this.stage && this.mode() === 'pill' && !this.content.querySelector(ZONE_ELEMENT)) {
      this.show(NOTHING, { step: 0, hidden: [] }, true);
      return true;
    }
    if (this.withCommit || frameLaidOut()) {
      this.look(true)();
      return true;
    }
    if (this.mode() === 'pill' && this.known().forms === 0) layOutFold(this.frame, 0);
    return false;
  }

  /** Reads the zone as it is laid out; what it returns fits it. A hidden surface has no room to decide by, and an open
   *  panel, a card or a notice stands in the island's place. An empty island's slot is closed, before any resize tells:
   *  what is read there would be remembered as no width. */
  private look(settled: boolean): () => void {
    const box = this.stage ?? this.content;
    const reserve = this.stage ? petIslandReserveFor(this.frame) : 0;
    const style = this.stage ? null : window.getComputedStyle(this.content);
    const padding = style ? Number.parseFloat(style.paddingLeft) + Number.parseFloat(style.paddingRight) || 0 : 0;
    const room = box.clientWidth - padding - 2 * reserve;
    const boxed = box.getClientRects().length > 0;
    this.scale = this.content.currentCSSZoom ?? 1;
    const measure = boxed && room > 0 && this.mode() === 'pill' ? this.known() : null;
    const asked = this.frame.hasAttribute(MEASURING);
    if (measure?.forms === 0 && asked) this.read(measure, 1);
    return () => {
      this.stage?.style.setProperty(PET_RESERVE, `${reserve}px`);
      const moved = room !== this.room;
      this.room = room;
      if (measure) this.fitContent(measure, settled);
      else if (room > 0 && this.mode() === 'panel' && (moved || asked)) this.fitBehindPanel();
      else if (boxed && asked) {
        this.frame.removeAttribute(MEASURING);
        foldTo(this.frame, this.shown?.step ?? 0);
      }
    };
  }

  private mode(): string | null {
    return this.stage ? this.frame.getAttribute('data-mode') : 'pill';
  }

  private known(): Measure {
    return rememberedMeasure(contentKey(this.content, this.zone, this.scale));
  }

  /** The panel keeps the width and the floor of the pill it opened from, which the new room may have changed. */
  private fitBehindPanel(): void {
    this.frame.style.setProperty('--island-measure-room', `${this.room}px`);
    this.frame.setAttribute('data-measuring-rest', '');
    this.fitContent(this.known(), true);
    this.frame.removeAttribute('data-measuring-rest');
    this.frame.style.removeProperty('--island-measure-room');
  }

  private fitContent(measure: Measure, settled: boolean): void {
    this.show(measure, this.solve(measure), settled);
  }

  private show(measure: Pick<Measure, 'widths' | 'pinned'>, fit: ZoneFit, settled: boolean): void {
    this.frame.removeAttribute(MEASURING);
    this.shown = fit;
    this.draw(measure, fit, settled);
  }

  /** The words are read first; the narrower forms only where the words do not fit. */
  private solve(measure: Measure): ZoneFit {
    if (measure.forms === 0) this.read(measure, 1);
    const { room, shown } = this;
    const { layout, keep } = this.view;
    const wraps = this.view.wraps === this.zone;
    // Words wait for a segment still to come, which could fold them again.
    const spare = this.content.querySelector(PENDING) ? Number.POSITIVE_INFINITY : FIT_EXPAND_MARGIN_PX;
    const fitted = () => fitZone(layout, this.zone, { ...measure, room, keep, wraps, shown, spare });
    const fit = fitted();
    if (fit.step === 0 || measure.forms === FOLD_FORMS) return fit;
    this.read(measure, FOLD_FORMS);
    return fitted();
  }

  private read(measure: Measure, forms: number): void {
    const items = itemsIn(this.content);
    // Usage alone narrows at the other steps (composer-usage-face.css).
    const everyStep = this.content.querySelector('.usage-face') !== null;
    for (let step = measure.forms; step < forms; step += 1) {
      if (!everyStep && step > 0 && sameFoldFit(step - 1, step)) {
        for (const widths of [...measure.widths.values(), measure.fixed]) widths[step] = widths[step - 1];
        continue;
      }
      layOutFold(this.frame, step);
      this.readStep(measure, items, step);
    }
    measure.forms = forms;
  }

  private readStep(measure: Measure, items: HTMLElement[], step: number): void {
    let fixed = 0;
    for (const item of items) {
      const id = itemId(item);
      const width = drawnWidth(item, this.scale);
      if (isPinned(id)) {
        if (width === 0) continue;
        measure.pinned.add(id);
        const alone = item.parentElement?.querySelectorAll(ITEM).length === 1;
        fixed += width + (alone && this.stage ? CAPSULE + SPACING.capsules : SPACING.items);
      } else if (width > 0) {
        const widths = measure.widths.get(id) ?? [];
        widths[step] = width;
        measure.widths.set(id, widths);
      }
    }
    measure.fixed[step] = fixed;
    if (step > 0) return;
    measure.spacing.capsule = this.stage ? CAPSULE : 0;
    for (const kind of ['line', 'dot'] as const) {
      const separator = this.content.querySelector(`.composer-separator[data-kind="${kind}"]`);
      if (!separator) continue;
      const style = window.getComputedStyle(separator);
      measure.spacing[kind] =
        separator.getBoundingClientRect().width / this.scale +
        (Number.parseFloat(style.marginLeft) || 0) +
        (Number.parseFloat(style.marginRight) || 0);
    }
  }

  /** `settled`: this frame's sizes are told already, or a panel is over the pill: its size at rest is read here. */
  private draw(measure: Pick<Measure, 'widths' | 'pinned'>, { step, hidden }: ZoneFit, settled: boolean): void {
    foldTo(this.frame, step);
    for (const item of itemsIn(this.content)) item.toggleAttribute('data-folded', hidden.includes(itemId(item)));
    const isShown = (id: string) => measure.pinned.has(id) || (measure.widths.has(id) && !hidden.includes(id));
    let any = false;
    for (const holder of this.content.querySelectorAll(HOLDER)) {
      const members = [...holder.querySelectorAll(`${ITEM}, .composer-separator`)];
      const ids = members.map(itemId);
      const idle = idleSeparators(ids, isShown);
      const empty = !ids.some((id) => !separatorKind(id) && isShown(id));
      members.forEach((member, index) => {
        if (separatorKind(ids[index])) member.toggleAttribute('data-idle', idle.includes(ids[index]));
      });
      holder.toggleAttribute('data-empty', empty);
      any ||= !empty;
    }
    this.onHidden?.(this.zone, hidden);
    if (!this.stage) return;
    this.frame.toggleAttribute('data-bare', !any);
    this.stage.toggleAttribute('data-bare', !any);
    this.frame.removeAttribute('data-crowded');
    if (step === LAST_STEP) this.frame.toggleAttribute('data-crowded', this.isCrowded());
    if (!any) restOnNothing(this.stage);
    else if (settled) this.readRest()();
    else this.rest.again();
  }

  /** Whether what never hides, a branch's name included, takes more than the island's room. */
  private isCrowded(): boolean {
    const boxes = [...this.content.querySelectorAll(DRAWN_CAPSULE)].map((capsule) => capsule.getBoundingClientRect());
    const span = Math.max(...boxes.map((box) => box.right)) - Math.min(...boxes.map((box) => box.left));
    return span > this.room * this.scale + 1;
  }

  /** The pill's size at rest, which an opened panel takes. */
  private readRest(): () => void {
    const stage = this.stage as HTMLElement;
    const drawn = this.frame.hasAttribute('data-spread')
      ? [...this.content.querySelectorAll(DRAWN_CAPSULE)]
      : [this.content];
    const boxes = drawn.map((element) => element.getBoundingClientRect());
    const width = Math.max(0, ...boxes.map((box) => box.width));
    const height = boxes[0]?.height ?? 0;
    return () => {
      if (width > 0) stage.style.setProperty(REST_WIDTH, `${width}px`);
      if (height > 0) stage.style.setProperty(REST_HEIGHT, `${height}px`);
    };
  }
}

/** Takes off what the fit wrote on an island: over a phone's own look another one decides (useIslandFit). */
export function leaveZone(island: HTMLElement): void {
  const stage = island.parentElement;
  for (const name of ['data-composer-fold', 'data-crowded']) island.removeAttribute(name);
  for (const element of [island, stage]) element?.removeAttribute('data-bare');
  for (const name of [REST_WIDTH, REST_HEIGHT, PET_RESERVE]) stage?.style.removeProperty(name);
}

/** Folds a zone of the composer into its room: `fitZone` decides, from the items' natural widths. It works on the
 *  drawn zone, outside React, so neither a keystroke nor a streamed value renders or reads anything for it. A surface kept
 *  off screen fits nothing; the commit that shows it does. `withCommit`: the caller reads what is drawn in that very
 *  commit, as the dock does of rows that make its height. */
export function useZoneFit(
  content: RefObject<HTMLElement | null>,
  zone: Zone,
  view: ComposerView,
  enabled = true,
  onHidden?: ZoneHidden,
  withCommit = view.wraps === zone
): void {
  const active = useSurfaceActive();
  const fitter = useMemo(() => new ZoneFitter(zone, view, onHidden, withCommit), [zone, view, onHidden, withCommit]);
  useLayoutEffect(() => {
    if (!enabled || !active || !content.current) return undefined;
    return fitter.watch(content.current);
  }, [content, fitter, enabled, active]);
}
