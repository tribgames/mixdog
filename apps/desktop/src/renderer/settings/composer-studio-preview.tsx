// The composer on its settings page: the real one's own classes, a sample conversation above it, and a handle that
// narrows it.
import { ArrowUp, Mic, Plus, X } from 'lucide-react';
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  type Capsule,
  type ComposerLayout,
  fitZone,
  type FoldStep,
  idleSeparators,
  isElement,
  type Place,
  placeOf,
  separatorKind,
  type Zone,
  type ZoneMeasure,
  ZONES,
} from '../composer-layout';
import { t } from '../i18n';
import { MxIcon } from '../MxIcon';
import {
  ElementFace,
  elementName,
  isDrawn,
  PICKERS,
  type StudioData,
  type StudioScene,
} from './composer-studio-elements';
import { Segmented } from './skin-panel';

/** The composer's width in a wide pane. */
const WIDEST = 768;
const NARROWEST = 320;
/** Nearer than this to the full width the handle lets go of it. */
const SNAP = 24;
const STAGE_MARGIN = 30;

/** How much smaller than life the preview is drawn, and the widest composer that then fits the stage. */
export function useStageSize(stage: RefObject<HTMLElement | null>): { zoom: number; full: number } {
  const [room, setRoom] = useState(0);
  useLayoutEffect(() => {
    const element = stage.current;
    if (!element) return undefined;
    const measure = () => setRoom(Math.max(0, element.clientWidth - STAGE_MARGIN));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [stage]);
  const zoom = room ? Math.min(0.82, Math.max(0.6, room / WIDEST)) : 0.82;
  return { zoom, full: room ? Math.min(WIDEST, Math.floor(room / zoom)) : WIDEST };
}

const ZONE_IDS = Object.keys(ZONES) as Zone[];
const STEPS: readonly FoldStep[] = [0, 1, 2, 3, 4, 5];
/** As composer-studio.css sets them. */
const SPACING: Record<Zone, ZoneMeasure['spacing']> = {
  island: { line: 5, dot: 5, items: 2, capsule: 10, capsules: 7, places: 8 },
  composer: { line: 5, dot: 5, items: 0, capsule: 0, capsules: 0, places: 8 },
  below: { line: 5, dot: 5, items: 0, capsule: 0, capsules: 0, places: 8 },
};

export type ZoneFits = Record<Zone, { step: FoldStep; hidden: string[] }>;
const WHOLE: ZoneFits = {
  island: { step: 0, hidden: [] },
  composer: { step: 0, hidden: [] },
  below: { step: 0, hidden: [] },
};

function roomOf(row: HTMLElement): number {
  const { paddingLeft, paddingRight } = window.getComputedStyle(row);
  const width = (node: Element) => node.getBoundingClientRect().width;
  const fixed = [...row.children].filter((child) => child.matches('[data-studio-fixed]'));
  const padding = (Number.parseFloat(paddingLeft) || 0) + (Number.parseFloat(paddingRight) || 0);
  const zoom = row.offsetWidth ? width(row) / row.offsetWidth : 1;
  return width(row) - (padding + 8 * fixed.length) * zoom - fixed.reduce((sum, child) => sum + width(child), 0);
}

/** Any mark folds, so what is whole wears none. */
function foldTo(node: HTMLElement, step: string | undefined): void {
  if (step && step !== '0') node.dataset.composerFold = step;
  else delete node.dataset.composerFold;
}

/** What each zone gives up to fit, read from the elements as they are drawn at every step. */
export function useZoneFits(
  dock: RefObject<HTMLElement | null>,
  layout: ComposerLayout,
  zoom: number,
  /** What may not hide. */
  keep: readonly string[],
  /** Shown whole whatever the room: its settings are open. */
  whole: string | null
): ZoneFits {
  const [fits, setFits] = useState(WHOLE);
  const [, fontsLanded] = useState(0);
  useEffect(() => {
    const fonts = document.fonts;
    const again = () => fontsLanded((times) => times + 1);
    fonts?.addEventListener?.('loadingdone', again);
    return () => fonts?.removeEventListener?.('loadingdone', again);
  }, []);
  useLayoutEffect(() => {
    if (!dock.current) return;
    const next = { ...WHOLE };
    for (const zone of ZONE_IDS) {
      const row = dock.current.querySelector<HTMLElement>(`[data-studio-zone="${zone}"]`);
      const items = [...(row?.querySelectorAll<HTMLElement>('[data-studio-id]') ?? [])].filter((node) =>
        isElement(node.dataset.studioId ?? '')
      );
      const room = row && items.length ? roomOf(row) / zoom : 0;
      // No box: the page is hidden.
      if (!row || room <= 0) continue;
      const shown = items.map((node) => node.dataset.composerFold);
      const widths = new Map<string, number[]>(items.map((node) => [node.dataset.studioId ?? '', []]));
      row.dataset.measuring = '';
      for (const step of STEPS) {
        for (const node of items) foldTo(node, node.dataset.studioId === whole ? undefined : String(step));
        for (const node of items)
          widths.get(node.dataset.studioId ?? '')?.push(node.getBoundingClientRect().width / zoom);
      }
      delete row.dataset.measuring;
      items.forEach((node, at) => {
        foldTo(node, shown[at]);
      });
      next[zone] = fitZone(layout, zone, { room, widths, spacing: SPACING[zone], keep });
    }
    if (JSON.stringify(next) !== JSON.stringify(fits)) setFits(next);
  });
  return fits;
}

export interface StudioItemHandlers {
  begin(event: ReactPointerEvent<HTMLElement>, id: string): void;
  clickCapture(event: ReactMouseEvent<HTMLElement>): void;
  press(id: string): void;
  remove(id: string): void;
  keyDown(event: ReactKeyboardEvent<HTMLElement>, id: string): void;
}

interface PreviewProps extends StudioItemHandlers {
  stage: RefObject<HTMLDivElement | null>;
  dock: RefObject<HTMLDivElement | null>;
  layout: ComposerLayout;
  fits: ZoneFits;
  data: StudioData;
  scene: StudioScene;
  onScene(scene: StudioScene): void;
  /** The element held by the pointer: its place shows, empty. */
  held: string | null;
  /** The element whose display settings are open. */
  picked: string | null;
  zoom: number;
  full: number;
  /** Null at the full width; narrower, the elements stay where they are. */
  width: number | null;
  onWidth(width: number | null): void;
}

const isDressed = (id: string) => id === 'context' || id === 'usage' || id.startsWith('usage:');

export function StudioPreview(props: PreviewProps) {
  const { stage, dock, layout, fits, data, scene, onScene, held, picked, zoom, full, width, onWidth } = props;
  const fresh = scene === 'new-task';
  const narrow = width !== null;
  const loose = fresh ? PICKERS.filter((id) => !placeOf(layout, id) && isDrawn(id, scene, data)) : [];
  const twoRows = [...ZONES.composer].some((place) => layout.places[place].length > 0);
  const lineEmpty =
    !loose.length &&
    [...ZONES.below].every((place) => !layout.places[place].flat().some((id) => isDrawn(id, scene, data)));

  const items = (capsule: Capsule, zone: Zone) => {
    const { step, hidden } = fits[zone];
    const still = idleSeparators(capsule);
    const now = idleSeparators(capsule, (id) => isDrawn(id, scene, data) && !hidden.includes(id));
    return capsule.map((id) => {
      const separator = separatorKind(id);
      const faint = still.includes(id);
      if (separator ? id !== held && now.includes(id) && (narrow || !faint) : !isDrawn(id, scene, data)) return null;
      return (
        <StudioItem
          key={id}
          id={id}
          name={elementName(id, data)}
          island={zone === 'island'}
          held={id === held}
          picked={id === picked}
          faint={faint}
          fold={separator || id === picked ? 0 : step}
          out={hidden.includes(id)}
          still={narrow}
          handlers={props}
        >
          {separator ? (
            <span className="composer-studio-separator" data-kind={separator} />
          ) : (
            <>
              <ElementFace id={id} layout={layout} data={data} />
              {fresh && PICKERS.includes(id) && <MxIcon name="chevron-down" size={12} aria-hidden="true" />}
            </>
          )}
        </StudioItem>
      );
    });
  };
  const place = (at: Place, zone: Zone) => {
    const capsules = layout.places[at].map((capsule) => items(capsule, zone));
    return (
      <div key={at} className="composer-studio-place" data-studio-place={at}>
        {zone === 'island'
          ? capsules.map(
              (capsule, index) =>
                capsule.some(Boolean) && (
                  // biome-ignore lint/suspicious/noArrayIndexKey: a capsule is known by its turn in the place, so it grows in place
                  <div key={index} className="composer-island" data-mode="pill">
                    <div className="composer-island-pill">{capsule}</div>
                  </div>
                )
            )
          : capsules.flat()}
      </div>
    );
  };

  return (
    <div ref={stage} className="composer-studio-stage" data-scene={scene}>
      <Segmented<StudioScene>
        label={t('Preview')}
        value={scene}
        options={[
          { value: 'conversation', label: t('In a conversation') },
          { value: 'new-task', label: t('New task') },
        ]}
        onChange={onScene}
      />
      <div className="composer-studio-talk" data-hidden={fresh || undefined} aria-hidden="true">
        <i />
        <i />
        {!twoRows && <i />}
      </div>
      <div ref={dock} className="composer-studio-dock composer-region" data-studio-dock="">
        <div className="composer-studio-island" data-studio-zone="island">
          {ZONES.island.map((at) => place(at, 'island'))}
        </div>
        <form
          className="composer"
          data-studio-field=""
          data-card={twoRows ? '' : undefined}
          onSubmit={(event) => event.preventDefault()}
        >
          <div className="composer-input-row">
            <div className="composer-text-field" />
          </div>
          <div className="composer-footer" data-studio-zone="composer">
            <span className="composer-tool" data-studio-fixed="" aria-hidden="true">
              <Plus size={16} />
            </span>
            {ZONES.composer.map((at) => place(at, 'composer'))}
            <span className="composer-primary-actions" data-studio-fixed="" aria-hidden="true">
              <span className="composer-tool composer-mic">
                <Mic size={16} />
              </span>
              <span className="send-button">
                <ArrowUp size={16} />
              </span>
            </span>
          </div>
        </form>
        <div className="composer-model-line" data-studio-zone="below" data-empty={lineEmpty || undefined}>
          {loose.length > 0 && (
            <span className="composer-studio-pickers" data-studio-fixed="">
              {loose.map((id) => (
                <span key={id} className="composer-studio-face">
                  <ElementFace id={id} layout={layout} data={data} />
                  <MxIcon name="chevron-down" size={12} aria-hidden="true" />
                </span>
              ))}
            </span>
          )}
          {ZONES.below.map((at) => place(at, 'below'))}
        </div>
        <Handle stage={stage} zoom={zoom} full={full} width={width} onWidth={onWidth} />
      </div>
    </div>
  );
}

function StudioItem({
  id,
  name,
  island,
  held,
  picked,
  faint,
  fold,
  out,
  still,
  handlers,
  children,
}: {
  id: string;
  name: string;
  island: boolean;
  held: boolean;
  picked: boolean;
  /** A separator that parts nothing where it stands. */
  faint: boolean;
  fold: FoldStep;
  /** Hidden for want of room. */
  out: boolean;
  /** Stays where it is: the preview is narrowed. */
  still: boolean;
  handlers: StudioItemHandlers;
  children: React.ReactNode;
}) {
  const separator = separatorKind(id) !== null;
  return (
    <span
      className="composer-studio-item"
      data-studio-id={id}
      data-separator={separator || undefined}
      data-held={held || undefined}
      data-picked={picked || undefined}
      data-faint={faint || undefined}
      data-composer-fold={fold || undefined}
      data-out={out || undefined}
      onPointerDown={still ? undefined : (event) => handlers.begin(event, id)}
      onClickCapture={handlers.clickCapture}
    >
      <button
        type="button"
        className={island && !separator ? 'composer-studio-face composer-island-seg' : 'composer-studio-face'}
        aria-label={name}
        aria-expanded={isDressed(id) ? picked : undefined}
        aria-keyshortcuts={still ? undefined : 'Alt+ArrowLeft Alt+ArrowRight Alt+ArrowUp Alt+ArrowDown Delete'}
        data-drag-handle={still ? undefined : 'grip touch'}
        onClick={() => handlers.press(id)}
        onKeyDown={still ? undefined : (event) => handlers.keyDown(event, id)}
      >
        {children}
      </button>
      {!still && (
        <button
          type="button"
          className="composer-studio-off"
          tabIndex={-1}
          aria-label={t('Remove {{name}}', { name })}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={() => handlers.remove(id)}
        >
          <X size={10} strokeWidth={3} aria-hidden="true" />
        </button>
      )}
    </span>
  );
}

/** The composer's right edge, dragged or moved with the arrow keys. */
function Handle({
  stage,
  zoom,
  full,
  width,
  onWidth,
}: Pick<PreviewProps, 'stage' | 'zoom' | 'full' | 'width' | 'onWidth'>) {
  const sizing = useRef(false);
  const narrowest = Math.min(NARROWEST, full);
  const set = (next: number) => onWidth(next > full - SNAP ? null : Math.max(narrowest, Math.round(next)));
  return (
    // biome-ignore lint/a11y/useSemanticElements: a draggable resize handle, not a thematic break; <hr> brings its own border and margins.
    <div
      className="composer-studio-handle"
      role="separator"
      aria-orientation="vertical"
      aria-label={t('Drag to see it in a narrow window')}
      aria-valuemin={narrowest}
      aria-valuemax={full}
      aria-valuenow={width ?? full}
      data-tooltip={t('Drag to see it in a narrow window')}
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        sizing.current = true;
        event.currentTarget.dataset.dragging = 'true';
      }}
      onPointerMove={(event) => {
        const box = stage.current?.getBoundingClientRect();
        if (!sizing.current || !box) return;
        set(2 * ((event.clientX - box.left - box.width / 2) / zoom - 8));
      }}
      onLostPointerCapture={(event) => {
        sizing.current = false;
        delete event.currentTarget.dataset.dragging;
      }}
      onKeyDown={(event) => {
        const next = {
          ArrowLeft: (width ?? full) - SNAP,
          ArrowRight: (width ?? full) + SNAP,
          Home: narrowest,
          End: full,
        }[event.key];
        if (next === undefined || event.altKey) return;
        event.preventDefault();
        set(next);
      }}
    />
  );
}
