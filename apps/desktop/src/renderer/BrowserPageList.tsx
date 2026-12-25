import { type CSSProperties, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { DesktopBrowserPageList } from '../shared/contract';
import { remoteBrowserImagePoint } from '../shared/remote-browser';
import { intersectRects, viewportRect } from './anchored-panel';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';

interface PageListProps {
  list: DesktopBrowserPageList;
  /** The page's picture, as input maps through it. */
  picture: RefObject<HTMLElement | null>;
  /** What takes the page's pointer input: a press there closes the engine's own list too. */
  page: RefObject<HTMLElement | null>;
  /** The line the page's typing goes through; focus returns to it. Absent on a phone, where focus raises the keyboard. */
  keyboard?: RefObject<HTMLElement | null>;
  /** A sheet at the picture's edge, closed by the phone's Back or a tap beside it. */
  phone?: boolean;
  choose(requestId: string, index: number | null): void;
}

/** The page's picture on the screen, and the list's element in it, in the layer's own pixels. */
interface Layer {
  left: number;
  top: number;
  width: number;
  height: number;
  element: { x: number; y: number; width: number; height: number };
}

/** Chromium's own list shows this many rows' height at most. */
const MAX_HEIGHT = 480;
/** With less room than this beside the element, the list lies over it. */
const MIN_HEIGHT = 60;
const PAGE_ROWS = 10;
const TYPED_MS = 500;

function layerOver(parent: Element | null | undefined, { list, picture }: PageListProps): Layer | null {
  const shown = picture.current?.getBoundingClientRect();
  const stage = parent?.getBoundingClientRect();
  const { viewport, box } = list;
  if (!shown || !stage || !(viewport.width > 0) || !(viewport.height > 0)) return null;
  // Fitted into its own box (object-fit: contain).
  const fit = Math.min(shown.width / viewport.width, shown.height / viewport.height);
  const [width, height] = [viewport.width * fit, viewport.height * fit];
  const left = shown.left + (shown.width - width) / 2;
  const top = shown.top + (shown.height - height) / 2;
  const seen = intersectRects(
    intersectRects({ left, top, right: left + width, bottom: top + height, width, height }, stage),
    viewportRect()
  );
  if (seen.width < 1 || seen.height < 1) return null;
  // The pane may be drawn scaled (a device frame larger than the pane): sizes inside it are scaled again.
  const scale = (parent as HTMLElement).offsetWidth ? stage.width / (parent as HTMLElement).offsetWidth : 1;
  return {
    left: (seen.left - stage.left) / scale,
    top: (seen.top - stage.top) / scale,
    width: seen.width / scale,
    height: seen.height / scale,
    element: {
      x: (left + box.x * fit - seen.left) / scale,
      y: (top + box.y * fit - seen.top) / scale,
      width: (box.width * fit) / scale,
      height: (box.height * fit) / scale,
    },
  };
}

const clamp = (value: number, most: number): number => Math.max(0, Math.min(value, most));

/** Under the element, or over it where there is more room; its start edge on the element's. */
function placeAt(layer: Layer, natural: { width: number; height: number }, rtl: boolean): CSSProperties {
  const { x, y, width, height } = layer.element;
  const below = layer.height - y - height;
  const above = y > below && below < Math.min(natural.height, MAX_HEIGHT);
  const beside = above ? y : below;
  const room = beside < MIN_HEIGHT ? layer.height : beside;
  const maxHeight = Math.min(MAX_HEIGHT, room);
  const taken = Math.min(natural.height, maxHeight);
  return {
    left: clamp(rtl ? x + width - natural.width : x, layer.width - natural.width),
    top: clamp(above ? y - taken : y + height, layer.height - taken),
    maxHeight,
  };
}

/** The open list of the page's select or suggesting field. It is the page's: drawn inside the page's picture, which
 *  it cannot leave, and as the browser draws one, not as the app's own menus. */
export function BrowserPageList(props: PageListProps) {
  const { list, choose, keyboard, page, picture, phone = false } = props;
  const { options, kind, rtl = false } = list;
  const isSelect = kind === 'select';
  const root = useRef<HTMLDivElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [layer, setLayer] = useState<Layer | null>(null);
  const [position, setPosition] = useState<CSSProperties>({});
  const [active, setActive] = useState(options[list.selected]?.disabled ? -1 : list.selected);
  const [answered, setAnswered] = useState(false);
  const typed = useRef({ text: '', at: 0 });

  const latest = useRef(props);
  latest.current = props;
  const { x, y, width, height } = list.box;
  // biome-ignore lint/correctness/useExhaustiveDependencies: placed anew for each box and viewport; the refs are read then.
  useLayoutEffect(() => {
    const parent = root.current?.parentElement;
    const place = () => setLayer(layerOver(parent, latest.current));
    place();
    const resized = new ResizeObserver(place);
    if (parent) resized.observe(parent);
    if (props.picture.current) resized.observe(props.picture.current);
    window.visualViewport?.addEventListener('resize', place);
    return () => {
      resized.disconnect();
      window.visualViewport?.removeEventListener('resize', place);
    };
  }, [x, y, width, height, list.viewport.width, list.viewport.height]);
  const open = layer !== null && !answered;
  // biome-ignore lint/correctness/useExhaustiveDependencies: measured again for each layer and set of options.
  useLayoutEffect(() => {
    if (!layer || !menu.current || phone) return;
    const natural = { width: menu.current.offsetWidth, height: menu.current.scrollHeight };
    setPosition(placeAt(layer, natural, rtl));
  }, [layer, options, phone, rtl]);

  const answer = (index: number | null, told = true) => {
    if (answered) return;
    setAnswered(true);
    if (told) choose(list.id, index);
  };
  const answerRef = useRef(answer);
  answerRef.current = answer;
  useEffect(() => {
    const pressed = ({ target, clientX, clientY }: PointerEvent) => {
      if (root.current?.contains(target as Node | null)) return;
      // Only a press on the picture reaches the page; the bars beside it take none.
      const bounds = page.current?.contains(target as Node | null) && picture.current?.getBoundingClientRect();
      const { viewport } = latest.current.list;
      const reaches = bounds && remoteBrowserImagePoint(bounds, viewport, { x: clientX, y: clientY });
      answerRef.current(null, !reaches);
    };
    const left = () => answerRef.current(null);
    window.addEventListener('pointerdown', pressed, true);
    window.addEventListener('blur', left);
    return () => {
      window.removeEventListener('pointerdown', pressed, true);
      window.removeEventListener('blur', left);
      queueMicrotask(() => {
        const focused = document.activeElement;
        if (!focused || focused === document.body) keyboard?.current?.focus({ preventScroll: true });
      });
    };
  }, [keyboard, page, picture]);
  useMobileBack(phone && open, () => answer(null));

  // biome-ignore lint/correctness/useExhaustiveDependencies: the active option is brought into sight as it changes and once the list has its height.
  useLayoutEffect(() => {
    const item = menu.current?.querySelector<HTMLElement>('[data-active="true"]');
    if (!item || !menu.current) return;
    const { scrollTop, clientHeight } = menu.current;
    if (item.offsetTop < scrollTop) menu.current.scrollTop = item.offsetTop;
    else if (item.offsetTop + item.offsetHeight > scrollTop + clientHeight)
      menu.current.scrollTop = item.offsetTop + item.offsetHeight - clientHeight;
  }, [active, position.maxHeight, open]);

  /** The next option that can be chosen from `from` on; `from` at the end of the list. */
  const walk = (from: number, step: number): number => {
    const stops = options.flatMap((option, index) => (option.disabled ? [] : [index]));
    if (!stops.length) return -1;
    if (!isSelect) return (from + step + options.length + (from < 0 && step < 0 ? 1 : 0)) % options.length;
    const at = stops.indexOf(from);
    return stops[clamp(at + step, stops.length - 1)];
  };
  const typeAhead = (key: string): boolean => {
    const now = performance.now();
    if (now - typed.current.at > TYPED_MS) typed.current.text = '';
    if (key === ' ' && !typed.current.text) return false;
    typed.current = { text: `${typed.current.text}${key}`.toLocaleLowerCase(), at: now };
    const { text } = typed.current;
    const found = options.findIndex(({ disabled, label }) => !disabled && label.toLocaleLowerCase().startsWith(text));
    if (found >= 0) setActive(found);
    return true;
  };
  const press = useRef<(event: KeyboardEvent) => void>(() => {});
  press.current = (event) => {
    if (event.isComposing || event.ctrlKey || event.metaKey || (event.altKey && isSelect)) return;
    const { key } = event;
    if (key === 'ArrowDown') setActive(walk(active, 1));
    else if (key === 'ArrowUp') setActive(walk(active, -1));
    else if (key === 'Escape') answer(null);
    else if (key === 'Enter' && (isSelect || active >= 0)) answer(active >= 0 ? active : null);
    else if (!isSelect) return;
    else if (key === 'PageDown') setActive(walk(active, PAGE_ROWS));
    else if (key === 'PageUp') setActive(walk(active, -PAGE_ROWS));
    else if (key === 'Home') setActive(walk(active, -options.length));
    else if (key === 'End') setActive(walk(active, options.length));
    else if (key === 'Tab') answer(null);
    else if (key === ' ' && !typeAhead(key)) answer(active >= 0 ? active : null);
    else if (key.length === 1 && key !== ' ') typeAhead(key);
    else if (key !== ' ') return;
    event.preventDefault();
    event.stopPropagation();
  };
  // A suggesting field keeps the focus and the typing; a select's list has both.
  useEffect(() => {
    if (!open) return undefined;
    if (isSelect && !phone) menu.current?.focus({ preventScroll: true });
    const target = isSelect ? menu.current : keyboard?.current;
    const listener = (event: KeyboardEvent) => press.current(event);
    target?.addEventListener('keydown', listener, true);
    return () => target?.removeEventListener('keydown', listener, true);
  }, [open, isSelect, phone, keyboard]);

  const optionId = (index: number) => `${list.id}-option-${index}`;
  // A sheet at the lower edge, or the upper one where it would cover the field being typed in.
  const onTop = layer !== null && !isSelect && layer.element.y > layer.height / 2;
  const sheet: CSSProperties = onTop ? { top: 0 } : { bottom: 0 };
  return (
    <div
      ref={root}
      className="browser-page-list"
      data-phone={phone ? '' : undefined}
      style={layer ? { left: layer.left, top: layer.top, width: layer.width, height: layer.height } : undefined}
    >
      {open && phone && (
        // biome-ignore lint/a11y/noStaticElementInteractions: the tap beside a sheet; Back closes it too.
        // biome-ignore lint/a11y/useKeyWithClickEvents: as above.
        <div className="browser-page-list-beside" onClick={() => answer(null)} />
      )}
      {open && (
        <div
          ref={menu}
          className="browser-page-options"
          role="listbox"
          dir={rtl ? 'rtl' : 'ltr'}
          tabIndex={-1}
          aria-label={isSelect ? t('Options') : t('Suggestions')}
          aria-activedescendant={active >= 0 ? optionId(active) : undefined}
          style={phone ? sheet : { ...position, minWidth: layer.element.width }}
          onPointerDown={(event) => event.preventDefault()}
          onMouseDown={(event) => event.preventDefault()}
        >
          {options.map((option, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a list told anew is another list, mounted anew.
            <div key={index} role="presentation">
              {option.separator && <hr />}
              {option.group && <div className="browser-page-option-group">{option.group}</div>}
              {/* biome-ignore lint/a11y/useKeyWithClickEvents: the keys are the listbox's. */}
              <div
                id={optionId(index)}
                role="option"
                className="browser-page-option"
                tabIndex={-1}
                aria-selected={index === list.selected}
                aria-disabled={option.disabled || undefined}
                data-active={index === active}
                onMouseMove={() => index !== active && !option.disabled && setActive(index)}
                onClick={() => !option.disabled && answer(index)}
              >
                {option.label || '\u00a0'}
                {option.detail && <small>{option.detail}</small>}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
