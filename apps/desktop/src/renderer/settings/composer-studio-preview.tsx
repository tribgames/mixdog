// The composer on its settings page: the real one's own classes, a sample conversation above it, and on a PC a handle
// that narrows it.
import { ArrowUp, Mic, Plus, X } from 'lucide-react';
import {
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  type ComposerLayout,
  idleSeparators,
  type LayoutScene,
  placeOf,
  separatorKind,
  type Zone,
  ZONES,
} from '../composer-layout';
import { composerView, zoneDraws, zoneHolds } from '../composer-surface-layout';
import { useZoneFit, type ZoneHidden } from '../composer-zone-fit';
import { ZonePlaces } from '../composer-zones';
import { t } from '../i18n';
import { elementControl, elementName, gripOf, isDrawn, type StudioData } from './composer-studio-elements';
import { Segmented } from '../ui/segments';

/** The composer's width in a wide pane. */
const WIDEST = 768;
const NARROWEST = 320;
/** Nearer than this to the full width the handle lets go of it. */
const SNAP = 24;
const STAGE_MARGIN = 30;
/** On a phone the preview is the composer as wide as it is there, this far from the screen's edges, and nearly as large. */
const PHONE = { edge: 12, widest: 800, stageMargin: 16 };

/** How much smaller than life the preview is drawn, and the widest composer that then fits the stage. */
export function useStageSize(stage: RefObject<HTMLElement | null>, phone: boolean): { zoom: number; full: number } {
  const [room, setRoom] = useState(0);
  useLayoutEffect(() => {
    const element = stage.current;
    if (!element) return undefined;
    const margin = phone ? PHONE.stageMargin : STAGE_MARGIN;
    const measure = () => setRoom(Math.max(0, element.clientWidth - margin));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [stage, phone]);
  if (phone) {
    const full = Math.min(PHONE.widest, window.innerWidth - 2 * PHONE.edge);
    return { zoom: room ? Math.min(1, room / full) : 1, full };
  }
  const zoom = room ? Math.min(0.82, Math.max(0.6, room / WIDEST)) : 0.82;
  return { zoom, full: room ? Math.min(WIDEST, Math.floor(room / zoom)) : WIDEST };
}

interface StudioItemHandlers {
  begin(event: ReactPointerEvent<HTMLElement>, id: string): void;
  longPress(event: ReactMouseEvent<HTMLElement>): void;
  clickCapture(event: ReactMouseEvent<HTMLElement>): void;
  press(id: string): void;
  remove(id: string): void;
  keyDown(event: ReactKeyboardEvent<HTMLElement>, id: string): void;
}

interface PreviewProps extends StudioItemHandlers {
  stage: RefObject<HTMLDivElement | null>;
  /** As a phone draws it, for a finger. */
  phone: boolean;
  /** Whether a press opens an element's settings. */
  opens(id: string): boolean;
  layout: ComposerLayout;
  /** Told what each zone hides for want of room. */
  onHidden: ZoneHidden;
  data: StudioData;
  /** Whose layout it is. */
  scene: LayoutScene;
  onScene(scene: LayoutScene): void;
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

export function StudioPreview(props: PreviewProps) {
  const { stage, phone, opens, layout, onHidden, data, scene, onScene, held, picked, zoom, full, width, onWidth } =
    props;
  const fresh = scene === 'new-task';
  const narrow = width !== null;
  const view = useMemo(() => {
    const { keep, wraps, ...drawn } = composerView(layout, { draft: fresh, phone });
    // What is held is dropped into one row.
    return { ...drawn, wraps: held === null ? wraps : null, keep: [...keep, held, picked].filter((id) => id !== null) };
  }, [layout, fresh, phone, held, picked]);
  const island = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLDivElement>(null);
  const line = useRef<HTMLDivElement>(null);
  // With the commit: what stands elsewhere now glides there from where it stood (`useGlide`).
  useZoneFit(island, 'island', view, true, onHidden, true);
  useZoneFit(field, 'composer', view, true, onHidden, true);
  useZoneFit(line, 'below', view, true, onHidden, true);
  const twoRows = zoneHolds(view, 'composer');
  /** How many capsules each place of the island holds. */
  const islanded = ZONES.island.map((place) => view.layout.places[place].length);
  const faint = narrow
    ? []
    : Object.values(view.layout.places).flatMap((capsules) => capsules.flatMap((c) => idleSeparators(c)));

  const zone = (id: Zone) => (
    <ZonePlaces
      zone={id}
      layout={view.layout}
      nodeOf={(element) => elementControl(element, layout, data, fresh)}
      around={(element, item) => {
        if (!separatorKind(element) && !isDrawn(element, scene, data)) return null;
        const drawn = (
          <span className="composer-studio-drawn" aria-hidden="true" inert>
            {item}
          </span>
        );
        // One a new task shows though the layout has it nowhere is not to be moved.
        if (!placeOf(layout, element)) return drawn;
        return (
          <StudioItem
            id={element}
            name={elementName(element, data)}
            held={element === held}
            picked={element === picked}
            faint={faint.includes(element)}
            still={narrow}
            phone={phone}
            opens={opens(element)}
            removes={!phone && !narrow}
            handlers={props}
          >
            {drawn}
          </StudioItem>
        );
      }}
    />
  );

  return (
    <div ref={stage} className="composer-studio-stage" data-scene={scene} data-look={view.look ?? undefined}>
      <Segmented<LayoutScene>
        label={t('Preview')}
        size="sm"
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
      <div className="composer-studio-dock composer-region" data-studio-dock="">
        <div
          className="composer-studio-island"
          style={
            {
              '--studio-gaps': islanded.reduce((gaps, capsules) => gaps + Math.max(0, capsules - 1), 0),
              '--studio-bare': islanded.filter((capsules) => capsules === 0).length,
            } as CSSProperties
          }
        >
          <div className="composer-island" data-mode="pill" data-zone="island" data-spread="">
            <div ref={island} className="composer-island-pill">
              {zone('island')}
            </div>
          </div>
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
          <div className="composer-footer">
            <span className="composer-tool" aria-hidden="true">
              <Plus size={16} />
            </span>
            <div
              ref={field}
              className="composer-zone"
              data-zone="composer"
              data-wraps={view.wraps === 'composer' || undefined}
            >
              {zone('composer')}
            </div>
            <span className="composer-primary-actions" aria-hidden="true">
              <span className="composer-tool composer-mic">
                <Mic size={16} />
              </span>
              <span className="send-button">
                <ArrowUp size={16} />
              </span>
            </span>
          </div>
        </form>
        <div
          ref={line}
          className="composer-zone composer-model-line"
          data-zone="below"
          data-wraps={view.wraps === 'below' || undefined}
          data-gone={zoneDraws(view, 'below') ? undefined : ''}
        >
          {zone('below')}
        </div>
        {!phone && <Handle stage={stage} zoom={zoom} full={full} width={width} onWidth={onWidth} />}
      </div>
    </div>
  );
}

/** An element as the composer draws it, under a button of its own. */
function StudioItem({
  id,
  name,
  held,
  picked,
  faint,
  still,
  phone,
  opens,
  removes,
  handlers,
  children,
}: {
  id: string;
  name: string;
  held: boolean;
  picked: boolean;
  /** A separator that parts nothing where it stands. */
  faint: boolean;
  /** Stays where it is: the preview is narrowed. */
  still: boolean;
  phone: boolean;
  /** A press opens its settings. */
  opens: boolean;
  /** Has a button of its own that takes it out. */
  removes: boolean;
  handlers: StudioItemHandlers;
  children: ReactNode;
}) {
  return (
    <span
      className="composer-studio-item"
      data-studio-id={id}
      data-separator={separatorKind(id) !== null || undefined}
      data-held={held || undefined}
      data-picked={picked || undefined}
      data-faint={faint || undefined}
      onPointerDown={still ? undefined : (event) => handlers.begin(event, id)}
      onClickCapture={handlers.clickCapture}
    >
      {children}
      <button
        type="button"
        className="composer-studio-face"
        aria-label={name}
        aria-expanded={opens ? picked : undefined}
        aria-keyshortcuts={still ? undefined : 'Alt+ArrowLeft Alt+ArrowRight Alt+ArrowUp Alt+ArrowDown Delete'}
        data-drag-handle={still ? undefined : gripOf(phone)}
        onContextMenu={handlers.longPress}
        onClick={() => handlers.press(id)}
        onKeyDown={still ? undefined : (event) => handlers.keyDown(event, id)}
      />
      {removes && (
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
