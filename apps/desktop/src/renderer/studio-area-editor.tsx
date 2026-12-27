import { Brush, Eraser, Lasso, type LucideIcon, Redo2, SquareDashed, Trash2, Undo2, X } from 'lucide-react';
import {
  type MutableRefObject,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { ProgressSpinner } from './ProgressSpinner';
import type { StudioEdit, StudioEditEngine } from './studio-support';

type Tool = 'brush' | 'lasso' | 'rectangle' | 'eraser';
type Point = [number, number];

/** One mark as drawn, in the picture's own pixels: the area is drawn again from the marks after an undo. */
interface Mark {
  tool: Tool | 'clear';
  /** A stroke's width. */
  size: number;
  points: Point[];
}

/** An edit not yet sent: the area painted so far, what an undo took back, and the change in words. */
export interface StudioAreaDraft {
  tool: Tool;
  size: number;
  marks: Mark[];
  undone: Mark[];
  instruction: string;
}

/** The area's ink: shown half over the picture; only where it lies reaches the edit. */
const INK = '#ff3fd2';
const SIZE_MIN = 4;
const SIZE_MAX = 160;
const SIZE_STEP = 8;

const TOOLS: ReadonlyArray<{ id: Tool; icon: LucideIcon; key: string; label: () => string }> = [
  { id: 'brush', icon: Brush, key: 'b', label: () => t('Brush') },
  { id: 'lasso', icon: Lasso, key: 'l', label: () => t('Lasso') },
  { id: 'rectangle', icon: SquareDashed, key: 'r', label: () => t('Rectangle') },
  { id: 'eraser', icon: Eraser, key: 'e', label: () => t('Eraser') },
];

/** Changes worded ahead, to start the instruction from. */
const PRESETS: ReadonlyArray<{ id: string; label: () => string; words: () => string }> = [
  {
    id: 'enhance',
    label: () => t('Enhance'),
    words: () => t('Improve the lighting, color and sharpness, and keep everything else as it is'),
  },
  { id: 'relight', label: () => t('Relight'), words: () => t('Relight it with soft, natural light') },
  { id: 'remove', label: () => t('Remove'), words: () => t('Remove it and fill the space to match its surroundings') },
];

function context2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D | null {
  // The area is read back after every mark to know whether anything is painted.
  return canvas.getContext('2d', { willReadFrequently: true });
}

function draw(context: CanvasRenderingContext2D, mark: Mark) {
  if (mark.tool === 'clear') {
    context.clearRect(0, 0, context.canvas.width, context.canvas.height);
    return;
  }
  const [first, ...rest] = mark.points;
  if (!first) return;
  context.globalCompositeOperation = mark.tool === 'eraser' ? 'destination-out' : 'source-over';
  context.fillStyle = INK;
  context.strokeStyle = INK;
  context.beginPath();
  if (mark.tool === 'rectangle') {
    const corner = rest[rest.length - 1] ?? first;
    context.rect(first[0], first[1], corner[0] - first[0], corner[1] - first[1]);
    context.fill();
    return;
  }
  context.moveTo(first[0], first[1]);
  for (const [x, y] of rest) context.lineTo(x, y);
  if (mark.tool === 'lasso') {
    context.closePath();
    context.fill();
    return;
  }
  // A tap leaves a dot.
  if (!rest.length) context.lineTo(first[0] + 0.01, first[1]);
  context.lineWidth = mark.size;
  context.lineCap = 'round';
  context.lineJoin = 'round';
  context.stroke();
}

function redraw(canvas: HTMLCanvasElement, marks: readonly Mark[]) {
  const context = context2d(canvas);
  if (!context) return;
  context.clearRect(0, 0, canvas.width, canvas.height);
  for (const mark of marks) draw(context, mark);
}

/** Whether any of the picture is painted. */
function inked(canvas: HTMLCanvasElement): boolean {
  const context = context2d(canvas);
  if (!context || !canvas.width || !canvas.height) return false;
  const { data } = context.getImageData(0, 0, canvas.width, canvas.height);
  for (let index = 3; index < data.length; index += 4) {
    if (data[index]) return true;
  }
  return false;
}

function clampSize(size: number): number {
  return Math.min(SIZE_MAX, Math.max(SIZE_MIN, size));
}

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

const isFocusableVisible = (element: HTMLElement): boolean =>
  !element.closest('[hidden]') && (typeof element.checkVisibility !== 'function' || element.checkVisibility());

const isTextEntry = (target: EventTarget | null): boolean =>
  target instanceof HTMLTextAreaElement ||
  (target instanceof HTMLInputElement &&
    !['range', 'checkbox', 'radio', 'button', 'submit', 'reset', 'color'].includes(target.type)) ||
  (target instanceof HTMLElement && target.isContentEditable);

/** Keeps Tab and Shift+Tab cycling through the editor's visible controls, in document order. */
function trapEditorTab(event: KeyboardEvent, editor: HTMLElement): void {
  const items = [...editor.querySelectorAll<HTMLElement>(FOCUSABLE)]
    .filter(isFocusableVisible)
    .sort((a, b) => (a === b ? 0 : a.compareDocumentPosition(b) & 4 ? -1 : 1));
  if (items.length === 0) {
    event.preventDefault();
    editor.focus({ preventScroll: true });
    return;
  }
  const first = items[0];
  const last = items[items.length - 1];
  if (!first || !last) return;
  const current = document.activeElement as HTMLElement | null;
  const index = current ? items.indexOf(current) : -1;
  if (!editor.contains(current)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus({ preventScroll: true });
  } else if (event.shiftKey && index <= 0) {
    event.preventDefault();
    last.focus({ preventScroll: true });
  } else if (!event.shiftKey && (index < 0 || index === items.length - 1)) {
    event.preventDefault();
    first.focus({ preventScroll: true });
  }
}

/** The editor of one picture's change: the area to change painted over it, or none for all of it, and the
 *  change in words. The area goes out as a mask at the size the picture is shown at; the edit fits it to
 *  the original. */
export function StudioAreaEditor({
  url,
  pending = false,
  engine,
  creditLimit,
  ownsPage,
  draft,
  onCancel,
  onSubmit,
}: {
  /** The picture as shown; '' while it is still being read (`pending`) or when it could not be. */
  url: string;
  /** The picture is still on its way: no URL yet, and no failure either. */
  pending?: boolean;
  engine: StudioEditEngine;
  /** The most one run may spend, when the engine spends connector credits. */
  creditLimit: number | null;
  /** Whether this Studio pane is active and focused, so page-level shortcuts belong to it. */
  ownsPage?: boolean;
  /** What the editor opens with, and what stands in it from then on. */
  draft?: MutableRefObject<StudioAreaDraft | null>;
  onCancel: () => void;
  onSubmit: (edit: Omit<StudioEdit, 'assetId'>) => void;
}) {
  const editorRef = useRef<HTMLDivElement>(null);
  const roomRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const cursorRef = useRef<HTMLSpanElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const stroke = useRef<{ pointer: number; mark: Mark } | null>(null);
  const ownsPageRef = useRef(ownsPage);
  ownsPageRef.current = ownsPage;
  const [picture, setPicture] = useState<Point | null>(null);
  const [fit, setFit] = useState<Point | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [tool, setTool] = useState<Tool>(() => draft?.current?.tool ?? 'brush');
  const [size, setSize] = useState(() => draft?.current?.size ?? 40);
  const [marks, setMarks] = useState<Mark[]>(() => draft?.current?.marks ?? []);
  const [undone, setUndone] = useState<Mark[]>(() => draft?.current?.undone ?? []);
  const [hasArea, setHasArea] = useState(false);
  const [instruction, setInstruction] = useState(() => draft?.current?.instruction ?? '');
  useLayoutEffect(() => {
    if (draft) draft.current = { tool, size, marks, undone, instruction };
  }, [draft, tool, size, marks, undone, instruction]);

  useMobileBack(true, onCancel, 'modal');
  // On a phone the keyboard would take the room of the picture to paint before anything is painted.
  useEffect(() => {
    if (isPhoneSurfaceMarked()) editorRef.current?.focus({ preventScroll: true });
    else promptRef.current?.focus({ preventScroll: true });
  }, []);
  useEffect(() => {
    setPicture(null);
    setFit(null);
    setLoadFailed(false);
    if (!url) {
      setLoadFailed(!pending);
      return undefined;
    }
    const image = new Image();
    image.onload = () => {
      if (image.naturalWidth > 0 && image.naturalHeight > 0) {
        setPicture([image.naturalWidth, image.naturalHeight]);
      } else {
        setLoadFailed(true);
      }
    };
    image.onerror = () => setLoadFailed(true);
    image.src = url;
    return () => {
      image.onload = null;
      image.onerror = null;
    };
  }, [url, pending]);
  useEffect(() => {
    if (!loadFailed) return;
    const editor = editorRef.current;
    const active = document.activeElement;
    // The canvas that held focus is gone by now, leaving it on the page.
    const lost = !active || active === document.body || active === document.documentElement;
    if (editor && (lost || editor.contains(active))) closeRef.current?.focus({ preventScroll: true });
  }, [loadFailed]);
  // The picture fits the stage at its own shape, however the stage is sized.
  useLayoutEffect(() => {
    const room = roomRef.current;
    if (!room || !picture) return undefined;
    const place = () => {
      const scale = Math.min(room.clientWidth / picture[0], room.clientHeight / picture[1]);
      setFit(scale > 0 ? [picture[0] * scale, picture[1] * scale] : null);
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(room);
    return () => observer.disconnect();
  }, [picture]);
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !fit) return;
    redraw(canvas, marks);
    setHasArea(inked(canvas));
  }, [marks, fit]);

  const words = instruction.trim();
  const ready = Boolean(!loadFailed && words && picture && (hasArea ? engine.edits.area : engine.edits.retouch));
  const submit = () => {
    const canvas = canvasRef.current;
    if (!ready || !canvas) return;
    onSubmit(
      inked(canvas)
        ? { id: 'area', instruction: words, mask: canvas.toDataURL('image/png') }
        : { id: 'retouch', instruction: words }
    );
  };
  const undo = () => {
    const last = marks[marks.length - 1];
    if (!last) return;
    setMarks(marks.slice(0, -1));
    setUndone([...undone, last]);
  };
  const redo = () => {
    const next = undone[undone.length - 1];
    if (!next) return;
    setUndone(undone.slice(0, -1));
    setMarks([...marks, next]);
  };
  const clear = () => {
    if (!hasArea) return;
    setMarks([...marks, { tool: 'clear', size: 0, points: [] }]);
    setUndone([]);
  };

  const pointAt = (event: ReactPointerEvent<HTMLCanvasElement>): Point => {
    const canvas = event.currentTarget;
    const box = canvas.getBoundingClientRect();
    return [
      ((event.clientX - box.left) * canvas.width) / box.width,
      ((event.clientY - box.top) * canvas.height) / box.height,
    ];
  };
  const follow = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const cursor = cursorRef.current;
    if (!cursor) return;
    const box = event.currentTarget.getBoundingClientRect();
    cursor.style.transform = `translate(${event.clientX - box.left}px, ${event.clientY - box.top}px)`;
    cursor.hidden = false;
  };
  const begin = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (event.button !== 0 || stroke.current) return;
    const canvas = event.currentTarget;
    // On a phone it takes the focus after the stroke: the keyboard put away by it moves the picture under the finger.
    if (!isPhoneSurfaceMarked()) canvas.focus({ preventScroll: true });
    canvas.setPointerCapture(event.pointerId);
    const scale = canvas.width / canvas.getBoundingClientRect().width;
    stroke.current = { pointer: event.pointerId, mark: { tool, size: size * scale, points: [pointAt(event)] } };
    redraw(canvas, [...marks, stroke.current.mark]);
  };
  const extend = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    follow(event);
    const current = stroke.current;
    if (!current || current.pointer !== event.pointerId) return;
    const point = pointAt(event);
    if (current.mark.tool === 'rectangle') current.mark.points = [current.mark.points[0] ?? point, point];
    else current.mark.points.push(point);
    redraw(event.currentTarget, [...marks, current.mark]);
  };
  const finish = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const current = stroke.current;
    if (!current || current.pointer !== event.pointerId) return;
    stroke.current = null;
    if (isPhoneSurfaceMarked()) event.currentTarget.focus({ preventScroll: true });
    setMarks([...marks, current.mark]);
    setUndone([]);
  };
  const abandon = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (stroke.current?.pointer !== event.pointerId) return;
    stroke.current = null;
    redraw(event.currentTarget, marks);
  };
  const hideCursor = () => {
    if (cursorRef.current) cursorRef.current.hidden = true;
  };

  const keyHandlerRef = useRef<(event: KeyboardEvent) => void>(() => {});
  keyHandlerRef.current = (event: KeyboardEvent) => {
    if (event.isComposing || event.defaultPrevented) return;
    const editor = editorRef.current;
    if (!editor) return;
    const target = event.target;
    const isNode = target !== null && typeof target === 'object' && 'nodeType' in target;
    const inEditor = Boolean(isNode && editor.contains(target as Node));
    const pane = editor.closest('.studio-root');
    const inPane = Boolean(pane && isNode && pane.contains(target as Node));
    const onPage =
      target === window || target === document || target === document.documentElement || target === document.body;
    const paneOwnsPage =
      ownsPageRef.current ??
      (!editor.closest('[inert]') &&
        pane?.getAttribute('data-surface-active') !== 'false' &&
        (!editor.closest('.pane-cell') || Boolean(editor.closest('.pane-cell.is-focused'))));
    if (!inEditor && !inPane && !(onPage && paneOwnsPage)) return;

    if (event.key === 'Tab') {
      trapEditorTab(event, editor);
      return;
    }

    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onCancel();
      return;
    }
    const command = event.ctrlKey || event.metaKey;
    if (command && event.key === 'Enter') {
      event.preventDefault();
      event.stopPropagation();
      submit();
      return;
    }
    if (isTextEntry(target)) return;
    const key = event.key.toLowerCase();
    if (command && (key === 'z' || key === 'y')) {
      event.preventDefault();
      event.stopPropagation();
      if (key === 'y' || event.shiftKey) redo();
      else undo();
      return;
    }
    if (command || event.altKey) return;
    const picked = TOOLS.find((entry) => entry.key === key);
    if (picked) {
      event.preventDefault();
      event.stopPropagation();
      setTool(picked.id);
    } else if (key === '[' || key === ']') {
      event.preventDefault();
      event.stopPropagation();
      setSize((current) => clampSize(current + (key === ']' ? SIZE_STEP : -SIZE_STEP)));
    }
  };
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => keyHandlerRef.current(event);
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  const stroked = tool === 'brush' || tool === 'eraser';
  return (
    <div
      ref={editorRef}
      className="studio-detail studio-paint"
      role="dialog"
      aria-modal="true"
      aria-label={t('Edit area')}
      tabIndex={-1}
    >
      <div className="studio-detail-card">
        <div className="studio-detail-stage">
          <div ref={roomRef} className="studio-paint-room">
            {loadFailed ? (
              <div className="studio-paint-error" role="alert">
                <p className="studio-paint-hint">{t("Couldn't load image.")}</p>
              </div>
            ) : !picture ? (
              <span className="studio-thumbnail-loading" role="status" aria-label={t('Loading image…')}>
                <ProgressSpinner size={20} className="studio-spinner" aria-hidden="true" />
              </span>
            ) : fit ? (
              <div className="studio-paint-frame" style={{ width: fit[0], height: fit[1] }}>
                <img
                  src={url}
                  alt=""
                  draggable={false}
                  onError={() => {
                    setPicture(null);
                    setLoadFailed(true);
                  }}
                />
                <canvas
                  ref={canvasRef}
                  tabIndex={-1}
                  width={picture[0]}
                  height={picture[1]}
                  data-tool={tool}
                  aria-label={t('Paint an area to edit, or leave blank for the whole image.')}
                  onPointerDown={begin}
                  onPointerMove={extend}
                  onPointerUp={finish}
                  onPointerCancel={abandon}
                  onPointerLeave={hideCursor}
                />
                {stroked ? (
                  <span ref={cursorRef} className="studio-paint-cursor" hidden style={{ width: size, height: size }} />
                ) : null}
              </div>
            ) : null}
          </div>
        </div>
        <aside className="studio-detail-side">
          <header>
            <b>{t('Edit area')}</b>
            <button type="button" className="studio-detail-close" aria-label={t('Close')} onClick={onCancel}>
              <X size={16} aria-hidden="true" />
            </button>
          </header>
          <div className="studio-paint-body">
            <div className="studio-paint-tools" role="toolbar" aria-label={t('Tools')}>
              {TOOLS.map(({ id, icon: Icon, label }) => (
                <button
                  key={id}
                  type="button"
                  className="studio-paint-tool"
                  aria-label={label()}
                  aria-pressed={tool === id}
                  title={label()}
                  onClick={() => setTool(id)}
                >
                  <Icon size={16} aria-hidden="true" />
                </button>
              ))}
              <span className="studio-paint-tools-gap" />
              <button
                type="button"
                className="studio-paint-tool"
                aria-label={t('Undo')}
                title={t('Undo')}
                disabled={!marks.length}
                onClick={undo}
              >
                <Undo2 size={16} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="studio-paint-tool"
                aria-label={t('Redo')}
                title={t('Redo')}
                disabled={!undone.length}
                onClick={redo}
              >
                <Redo2 size={16} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="studio-paint-tool"
                aria-label={t('Clear all')}
                title={t('Clear all')}
                disabled={!hasArea}
                onClick={clear}
              >
                <Trash2 size={16} aria-hidden="true" />
              </button>
            </div>
            <label className="studio-paint-size">
              <span>{t('Brush size')}</span>
              <input
                type="range"
                min={SIZE_MIN}
                max={SIZE_MAX}
                step={2}
                value={size}
                disabled={!stroked}
                onChange={(event) => setSize(clampSize(Number(event.target.value)))}
              />
            </label>
            <p className="studio-paint-hint">
              {hasArea
                ? t('Only the painted area changes.')
                : t('Paint an area to edit, or leave blank for the whole image.')}
            </p>
            <textarea
              ref={promptRef}
              className="studio-paint-prompt"
              value={instruction}
              placeholder={t('What should change?')}
              aria-label={t('What should change?')}
              onChange={(event) => setInstruction(event.target.value)}
            />
            <div className="studio-paint-presets">
              {PRESETS.map(({ id, label, words: preset }) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => {
                    setInstruction(preset());
                    promptRef.current?.focus({ preventScroll: true });
                  }}
                >
                  {label()}
                </button>
              ))}
            </div>
          </div>
          <footer className="studio-paint-foot">
            <p className="studio-paint-note">
              {engine.label} · {engine.laneLabel}
              {creditLimit !== null ? ` · ${t('Up to {{credits}} credits', { credits: creditLimit })}` : ''}
            </p>
            <div className="studio-paint-actions">
              {loadFailed ? (
                <button ref={closeRef} type="button" onClick={onCancel}>
                  {t('Close')}
                </button>
              ) : (
                <>
                  <button type="button" onClick={onCancel}>
                    {t('Cancel')}
                  </button>
                  <button type="button" className="studio-paint-go" disabled={!ready} onClick={submit}>
                    {t('Generate')}
                  </button>
                </>
              )}
            </div>
          </footer>
        </aside>
      </div>
    </div>
  );
}
