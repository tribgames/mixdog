import { Minus, Plus, Shrink } from 'lucide-react';
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MutableRefObject,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useRef,
  useState,
} from 'react';
import { t } from './i18n';

/** Scale 1 is the picture fitted to the stage; x and y move its centre from the stage's, in pixels. */
interface ZoomView {
  scale: number;
  x: number;
  y: number;
}

const FIT: ZoomView = { scale: 1, x: 0, y: 0 };
const STEP = 1.5;
/** A press that moves less than this is a click, not a drag. */
const DRAG_SLOP = 4;

interface Geometry {
  /** The fitted picture's size. */
  width: number;
  height: number;
  /** The stage's size and centre. */
  stageWidth: number;
  stageHeight: number;
  centerX: number;
  centerY: number;
  naturalWidth: number;
}

function clampView(view: ZoomView, geometry: Geometry, maxScale: number): ZoomView {
  const scale = Math.min(maxScale, Math.max(1, view.scale));
  if (scale === 1) return FIT;
  const reachX = Math.max(0, (scale * geometry.width - geometry.stageWidth) / 2);
  const reachY = Math.max(0, (scale * geometry.height - geometry.stageHeight) / 2);
  return {
    scale,
    x: Math.min(reachX, Math.max(-reachX, view.x)),
    y: Math.min(reachY, Math.max(-reachY, view.y)),
  };
}

/** `view` scaled to `scale` with the picture's point under (`px`, `py`), from the stage's centre, kept there. */
function zoomAround(view: ZoomView, scale: number, px: number, py: number): ZoomView {
  const ratio = scale / view.scale;
  return { scale, x: px - ratio * (px - view.x), y: py - ratio * (py - view.y) };
}

/** A picture on the detail stage that zooms in the app: a click or tap zooms in where it lands and again
 *  fits it, the wheel and a pinch change the scale, a drag moves it while zoomed. */
export function StudioZoomImage({
  src,
  swiped,
  cancelSwipe,
  onError,
  onZoomedChange,
}: {
  src: string;
  /** Set when a swipe on the stage paged the detail: the tap that ends it is no click. */
  swiped: MutableRefObject<boolean>;
  /** Stops the stage's swipe once a gesture here owns the touch. */
  cancelSwipe: () => void;
  onError: () => void;
  onZoomedChange?: (zoomed: boolean) => void;
}) {
  const frame = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const image = useRef<HTMLImageElement>(null);
  const [view, setView] = useState<ZoomView>(FIT);
  const viewRef = useRef(view);
  viewRef.current = view;
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const gesture = useRef<
    | { kind: 'pan'; startX: number; startY: number; from: ZoomView }
    | { kind: 'pinch'; distance: number; midX: number; midY: number; from: ZoomView }
    | null
  >(null);
  const dragged = useRef(false);
  const zoomed = view.scale > 1;

  const onZoomedChangeRef = useRef(onZoomedChange);
  onZoomedChangeRef.current = onZoomedChange;
  useEffect(() => {
    onZoomedChangeRef.current?.(zoomed);
  }, [zoomed]);
  useEffect(() => () => onZoomedChangeRef.current?.(false), []);

  const geometry = (): Geometry | null => {
    const stage = button.current?.getBoundingClientRect();
    const picture = image.current;
    if (!stage || !picture?.offsetWidth || !picture.offsetHeight) return null;
    return {
      width: picture.offsetWidth,
      height: picture.offsetHeight,
      stageWidth: stage.width,
      stageHeight: stage.height,
      centerX: stage.left + stage.width / 2,
      centerY: stage.top + stage.height / 2,
      naturalWidth: picture.naturalWidth || picture.offsetWidth,
    };
  };
  const maxScaleOf = (shape: Geometry) => Math.max(8, (2 * shape.naturalWidth) / shape.width);
  const apply = (next: ZoomView, shape: Geometry) => {
    const clamped = clampView(next, shape, maxScaleOf(shape));
    if (clamped.scale === 1) fit();
    else setView(clamped);
  };
  /** Zooms to `scale` around the client point, the stage's centre when none is given. */
  const zoomTo = (scale: number, clientX?: number, clientY?: number) => {
    const shape = geometry();
    if (!shape) return;
    const target = Math.min(maxScaleOf(shape), Math.max(1, scale));
    const px = clientX === undefined ? 0 : clientX - shape.centerX;
    const py = clientY === undefined ? 0 : clientY - shape.centerY;
    apply(zoomAround(viewRef.current, target, px, py), shape);
  };
  const actualSize = () => {
    const shape = geometry();
    if (shape) zoomTo(shape.naturalWidth / shape.width);
  };

  // The wheel must be able to cancel its scroll, which React's passive listener cannot.
  useEffect(() => {
    const node = frame.current;
    if (!node) return undefined;
    const onWheel = (event: WheelEvent) => {
      const shape = geometry();
      if (!shape) return;
      event.preventDefault();
      const unit = event.deltaMode === 1 ? 0.05 : 0.002;
      const target = Math.min(maxScaleOf(shape), Math.max(1, viewRef.current.scale * Math.exp(-event.deltaY * unit)));
      apply(zoomAround(viewRef.current, target, event.clientX - shape.centerX, event.clientY - shape.centerY), shape);
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return () => node.removeEventListener('wheel', onWheel);
  });

  const pinchOf = () => {
    const [first, second] = [...pointers.current.values()];
    if (!first || !second) return null;
    return {
      distance: Math.hypot(second.x - first.x, second.y - first.y) || 1,
      midX: (first.x + second.x) / 2,
      midY: (first.y + second.y) / 2,
    };
  };
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    if ((event.target as Element).closest('.studio-zoom-bar')) return;
    pointers.current.set(event.pointerId, { x: event.clientX, y: event.clientY });
    dragged.current = false;
    const pinch = pointers.current.size === 2 ? pinchOf() : null;
    if (pinch) {
      cancelSwipe();
      gesture.current = { kind: 'pinch', ...pinch, from: viewRef.current };
    } else if (viewRef.current.scale > 1 && pointers.current.size === 1) {
      gesture.current = { kind: 'pan', startX: event.clientX, startY: event.clientY, from: viewRef.current };
    } else {
      return;
    }
    // A zoomed picture's drags are its own: the stage must not page the detail.
    event.stopPropagation();
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!pointers.current.has(event.pointerId)) return;
    pointers.current.set(event.pointerId, { x: event.clientX, y: event.clientY });
    const current = gesture.current;
    const shape = current ? geometry() : null;
    if (!current || !shape) return;
    if (current.kind === 'pan') {
      const dx = event.clientX - current.startX;
      const dy = event.clientY - current.startY;
      if (!dragged.current && Math.hypot(dx, dy) < DRAG_SLOP) return;
      dragged.current = true;
      apply({ ...current.from, x: current.from.x + dx, y: current.from.y + dy }, shape);
      return;
    }
    const pinch = pinchOf();
    if (!pinch) return;
    dragged.current = true;
    const scale = Math.min(maxScaleOf(shape), Math.max(1, (current.from.scale * pinch.distance) / current.distance));
    // The point first under the fingers' middle stays under it as they move.
    const startX = current.midX - shape.centerX;
    const startY = current.midY - shape.centerY;
    const scaled = zoomAround(current.from, scale, startX, startY);
    apply({ ...scaled, x: scaled.x + pinch.midX - current.midX, y: scaled.y + pinch.midY - current.midY }, shape);
  };
  const onPointerEnd = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(event.pointerId)) return;
    const current = gesture.current;
    if (!current) return;
    event.stopPropagation();
    if (current.kind === 'pinch' && pointers.current.size === 1 && viewRef.current.scale > 1) {
      // The finger left on the picture carries on moving it.
      const [rest] = [...pointers.current.values()];
      if (rest) gesture.current = { kind: 'pan', startX: rest.x, startY: rest.y, from: viewRef.current };
      return;
    }
    if (pointers.current.size === 0) gesture.current = null;
  };

  /** Fits the picture again; the bar goes with the zoom, so its focus moves to the picture. */
  const fit = () => {
    if (frame.current?.querySelector('.studio-zoom-bar')?.contains(document.activeElement)) {
      button.current?.focus({ preventScroll: true });
    }
    setView(FIT);
  };
  const toggle = (clientX?: number, clientY?: number) => {
    if (viewRef.current.scale > 1) fit();
    else zoomTo(2, clientX, clientY);
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === 'Escape' && viewRef.current.scale > 1) {
      // Escape fits the picture again before it closes the detail.
      event.preventDefault();
      fit();
    } else if (event.key === '+' || event.key === '=') {
      event.preventDefault();
      zoomTo(viewRef.current.scale * STEP);
    } else if (event.key === '-') {
      event.preventDefault();
      zoomTo(viewRef.current.scale / STEP);
    } else if (event.key === '0') {
      event.preventDefault();
      fit();
    }
  };

  const shape = zoomed ? geometry() : null;
  const percent = shape ? Math.round(((view.scale * shape.width) / shape.naturalWidth) * 100) : 0;
  // The part of the picture in view, as fractions of the whole, for the map in the corner.
  const seen = shape
    ? {
        left: Math.max(0, (-shape.stageWidth / 2 - view.x) / view.scale / shape.width + 0.5),
        right: Math.min(1, (shape.stageWidth / 2 - view.x) / view.scale / shape.width + 0.5),
        top: Math.max(0, (-shape.stageHeight / 2 - view.y) / view.scale / shape.height + 0.5),
        bottom: Math.min(1, (shape.stageHeight / 2 - view.y) / view.scale / shape.height + 0.5),
      }
    : null;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the drags and keys belong to the picture's button and the bar inside; this only gathers them
    <div
      ref={frame}
      className="studio-zoom"
      data-zoomed={zoomed ? 'true' : undefined}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerEnd}
      onPointerCancel={onPointerEnd}
      onKeyDown={onKeyDown}
      // The picture's click is taken here: while panning holds the pointer captured, the browser sends the
      // click to this frame rather than to the button under it.
      onClick={(event) => {
        if ((event.target as Element).closest('.studio-zoom-bar')) return;
        // A swipe that paged the detail, or a drag that moved the picture, is no click.
        if (swiped.current || dragged.current) {
          swiped.current = false;
          dragged.current = false;
          return;
        }
        toggle(event.detail ? event.clientX : undefined, event.detail ? event.clientY : undefined);
      }}
    >
      <button
        ref={button}
        type="button"
        className="studio-detail-media-open"
        aria-label={zoomed ? t('Fit to window') : t('Zoom in')}
      >
        {/* alt stays empty: a prompt here painted as a wall of text in the image's place until the display
            rendition landed. The button carries the label and the side rail shows the prompt itself. */}
        <img
          ref={image}
          src={src}
          alt=""
          draggable={false}
          style={zoomed ? { transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` } : undefined}
          onError={onError}
        />
      </button>
      {zoomed && seen ? (
        <>
          <span className="studio-zoom-map" aria-hidden="true">
            <img src={src} alt="" draggable={false} />
            <span
              style={{
                left: `${seen.left * 100}%`,
                top: `${seen.top * 100}%`,
                width: `${Math.max(0, seen.right - seen.left) * 100}%`,
                height: `${Math.max(0, seen.bottom - seen.top) * 100}%`,
              }}
            />
          </span>
          <div className="studio-zoom-bar" role="toolbar" aria-label={t('Zoom')}>
            <button
              type="button"
              aria-label={t('Zoom out')}
              data-tooltip={t('Zoom out')}
              onClick={() => (view.scale / STEP <= 1 ? fit() : zoomTo(view.scale / STEP))}
            >
              <Minus size={15} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="studio-zoom-value"
              aria-label={`${t('Actual size')} (${percent}%)`}
              data-tooltip={t('Actual size')}
              onClick={actualSize}
            >
              {percent}%
            </button>
            <button
              type="button"
              aria-label={t('Zoom in')}
              data-tooltip={t('Zoom in')}
              onClick={() => zoomTo(view.scale * STEP)}
            >
              <Plus size={15} aria-hidden="true" />
            </button>
            <button type="button" aria-label={t('Fit to window')} data-tooltip={t('Fit to window')} onClick={fit}>
              <Shrink size={15} aria-hidden="true" />
            </button>
          </div>
        </>
      ) : null}
    </div>
  );
}
