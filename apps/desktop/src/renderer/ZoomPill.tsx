import { Check, ChevronDown, Minus, Plus } from 'lucide-react';
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

import { BROWSER_ZOOM_PRESETS, BROWSER_ZOOM_RANGE, stepZoom, type ZoomRange } from './zoom-range';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import './zoom-pill.css';

interface ZoomPillLead {
  label: string;
  checked: boolean;
  onSelect(): void;
}

const SAME_SCALE = 0.005;

export function ZoomPill({
  level,
  onChange,
  range = BROWSER_ZOOM_RANGE,
  presets = BROWSER_ZOOM_PRESETS,
  step = (current, direction) => stepZoom(current, direction, range),
  lead,
  before,
  steps = true,
}: {
  /** False: only `before` shows (nothing the zoom would change is shown). */
  steps?: boolean;
  /** Controls ahead of the zoom steps (Visualize's pane switcher); a
   *  separator follows them. */
  before?: ReactNode;
  /** The resolved scale (1 = 100%). */
  level: number;
  onChange(level: number): void;
  range?: ZoomRange;
  presets?: readonly number[];
  /** Next scale for − / +. */
  step?(level: number, direction: 1 | -1): number;
  /** First menu entry, e.g. "Fit width"; defaults to "Zoom to 100%". */
  lead?: ZoomPillLead;
}) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const percentRef = useRef<HTMLButtonElement | null>(null);
  const [open, setOpen] = useState(false);
  const sheet = usePhoneSheet(open, () => setOpen(false));
  const percent = Math.round(level * 100);
  const head: ZoomPillLead = lead ?? {
    label: t('Zoom to {{value0}}%', { value0: 100 }),
    checked: Math.abs(level - 1) < SAME_SCALE,
    onSelect: () => onChange(1),
  };

  useMobileBack(open, () => setOpen(false));

  useEffect(() => {
    if (!open) return undefined;
    const close = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!rootRef.current?.contains(target) && !menuRef.current?.contains(target)) setOpen(false);
    };
    document.addEventListener('pointerdown', close, true);
    return () => document.removeEventListener('pointerdown', close, true);
  }, [open]);

  const choose = (apply: () => void, event: { detail: number }) => {
    setOpen(false);
    apply();
    // Keyboard users keep their place; a mouse pick leaves nothing focused.
    if (event.detail === 0) percentRef.current?.focus();
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape' && open) {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      percentRef.current?.focus();
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const items = [...(menuRef.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]') ?? [])];
    if (!open && event.target === percentRef.current) {
      event.preventDefault();
      setOpen(true);
      return;
    }
    if (!items.length) return;
    event.preventDefault();
    const at = items.indexOf(document.activeElement as HTMLElement);
    const delta = event.key === 'ArrowDown' ? 1 : -1;
    items[(at + delta + items.length) % items.length]?.focus();
  };

  // Buttons never take focus from a press, so the pill does not stay "focused"
  // (and therefore revealed) after a mouse click.
  const keepFocus = (event: { preventDefault(): void }) => event.preventDefault();

  const menu = (
    <div
      ref={menuRef}
      className="browser-zoom-menu"
      role="menu"
      aria-label={t('Zoom options')}
      data-phone-sheet={sheet ? '' : undefined}
    >
      {sheet && <PhoneSheetHead title={t('Zoom options')} />}
      <button
        type="button"
        role="menuitemradio"
        aria-checked={head.checked}
        className="browser-zoom-menu-item"
        onMouseDown={keepFocus}
        onClick={(event) => choose(head.onSelect, event)}
      >
        <span className="browser-zoom-menu-check" aria-hidden="true">
          {head.checked && <Check size={12} />}
        </span>
        {head.label}
      </button>
      {presets.map((preset) => {
        const checked = !head.checked && Math.abs(level - preset) < SAME_SCALE;
        return (
          <button
            key={preset}
            type="button"
            role="menuitemradio"
            aria-checked={checked}
            className="browser-zoom-menu-item"
            onMouseDown={keepFocus}
            onClick={(event) => choose(() => onChange(preset), event)}
          >
            <span className="browser-zoom-menu-check" aria-hidden="true">
              {checked && <Check size={12} />}
            </span>
            {Math.round(preset * 100)}%
          </button>
        );
      })}
    </div>
  );

  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border, padding and min-width into the floating pill.
    <div
      ref={rootRef}
      className="browser-zoom-pill"
      role="group"
      aria-label={t('Zoom')}
      // Pointer events on the pill must never reach the surface below: the
      // phone pane turns every press into a page gesture.
      onPointerDown={(event) => event.stopPropagation()}
      onPointerUp={(event) => event.stopPropagation()}
      onWheel={(event) => event.stopPropagation()}
      onKeyDown={onKeyDown}
    >
      {before}
      {before && steps ? <span className="browser-zoom-separator" aria-hidden="true" /> : null}
      {steps ? (
        <>
          <button
            type="button"
            className="browser-zoom-step"
            disabled={level <= range.min}
            onMouseDown={keepFocus}
            onClick={() => onChange(step(level, -1))}
            aria-label={t('Zoom out')}
          >
            <Minus size={14} aria-hidden="true" />
          </button>
          <div className="browser-zoom-percent-wrap">
            <button
              ref={percentRef}
              type="button"
              className="browser-zoom-percent"
              aria-haspopup="menu"
              aria-expanded={open}
              aria-label={`${t('Zoom options')}: ${percent}%`}
              onMouseDown={keepFocus}
              onClick={() => setOpen((current) => !current)}
            >
              <span>{percent}%</span>
              <ChevronDown size={12} aria-hidden="true" />
            </button>
            {/* The pill floats inside its pane: a sheet goes to the body to span the screen. */}
            {open && (sheet ? createPortal(menu, document.body) : menu)}
          </div>
          <button
            type="button"
            className="browser-zoom-step"
            disabled={level >= range.max}
            onMouseDown={keepFocus}
            onClick={() => onChange(step(level, 1))}
            aria-label={t('Zoom in')}
          >
            <Plus size={14} aria-hidden="true" />
          </button>
        </>
      ) : null}
    </div>
  );
}
