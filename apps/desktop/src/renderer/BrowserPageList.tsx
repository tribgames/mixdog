import { type CSSProperties, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { DesktopBrowserPageList } from '../shared/contract';
import { anchoredPanelGeometry, anchoredPanelStyle, paneBounds, rectFrom } from './anchored-panel';
import { t } from './i18n';
import { OpenSelect } from './OpenSelect';

interface PageListProps {
  list: DesktopBrowserPageList;
  frame: { width: number; height: number; viewportWidth: number; viewportHeight: number };
  /** The page's picture, as input maps through it. */
  picture: RefObject<HTMLElement | null>;
  /** What takes the page's pointer input: a press there closes the engine's own list too. */
  page: RefObject<HTMLElement | null>;
  /** The line the page's typing goes through; focus returns to it. Absent on a phone, where focus raises the keyboard. */
  keyboard?: RefObject<HTMLElement | null>;
  choose(requestId: string, index: number | null): void;
}

/** The element's box over the page's picture, which is fitted into its own box (object-fit: contain). */
function placeOver(anchor: HTMLElement, { list, frame, picture }: PageListProps): CSSProperties {
  const bounds = picture.current?.getBoundingClientRect();
  const parent = anchor.parentElement?.getBoundingClientRect();
  if (!bounds || !parent || !frame.viewportWidth || !frame.viewportHeight) return {};
  const fit = Math.min(bounds.width / frame.width, bounds.height / frame.height);
  const scaleX = (fit * frame.width) / frame.viewportWidth;
  const scaleY = (fit * frame.height) / frame.viewportHeight;
  return {
    left: bounds.left + (bounds.width - fit * frame.width) / 2 - parent.left + list.box.x * scaleX,
    top: bounds.top + (bounds.height - fit * frame.height) / 2 - parent.top + list.box.y * scaleY,
    width: list.box.width * scaleX,
    height: list.box.height * scaleY,
  };
}

/** The open list of the page's select or suggesting field, in the app's own menu over the element's place. */
export function BrowserPageList(props: PageListProps) {
  const { list, choose, keyboard, page } = props;
  const anchor = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<CSSProperties | null>(null);
  const [answered, setAnswered] = useState(false);
  const { x, y, width, height } = list.box;
  // biome-ignore lint/correctness/useExhaustiveDependencies: placed anew for each box and picture size; the refs are read then.
  useLayoutEffect(() => {
    if (anchor.current) setPlace(placeOver(anchor.current, props));
  }, [x, y, width, height, props.frame.viewportWidth, props.frame.viewportHeight, props.frame.width]);

  const answer = (index: number | null, told = true) => {
    if (answered) return;
    setAnswered(true);
    if (told) choose(list.id, index);
  };
  const answerRef = useRef(answer);
  answerRef.current = answer;
  useEffect(() => {
    const pressed = ({ target }: PointerEvent) => {
      if (page.current?.contains(target as Node | null)) answerRef.current(null, false);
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
  }, [keyboard, page]);

  return (
    <div ref={anchor} className="browser-page-list" style={place ?? undefined}>
      {place && !answered && list.kind === 'select' && (
        <OpenSelect
          autoOpen
          ariaLabel={t('Options')}
          menuMinWidth={Math.round(Number(place.width) || 0)}
          options={list.options.map((option, index) => ({
            value: String(index),
            label: option.label,
            disabled: option.disabled,
            separatorBefore: option.separator,
            groupLabel: option.group,
          }))}
          value={String(list.selected)}
          onChange={(value) => answer(Number(value))}
          onClose={() => answer(null)}
        />
      )}
      {place && !answered && list.kind === 'suggestions' && (
        <Suggestions list={list} anchor={anchor} place={place} keyboard={keyboard} answer={answer} />
      )}
    </div>
  );
}

/** The field keeps the focus and the typing; the arrows, Enter and Escape are the list's while it is open. */
function Suggestions({
  list,
  anchor,
  place,
  keyboard,
  answer,
}: {
  list: DesktopBrowserPageList;
  anchor: RefObject<HTMLDivElement | null>;
  place: CSSProperties;
  keyboard: PageListProps['keyboard'];
  answer(index: number | null): void;
}) {
  const { options } = list;
  const menu = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState(-1);
  const [position, setPosition] = useState<CSSProperties>({});
  // biome-ignore lint/correctness/useExhaustiveDependencies: measured again once the anchor stands at its place.
  useLayoutEffect(() => {
    if (!anchor.current || !menu.current) return;
    const trigger = rectFrom(anchor.current);
    const geometry = anchoredPanelGeometry({
      trigger,
      bounds: paneBounds(anchor.current),
      preferredWidth: Math.max(160, trigger.width),
      naturalHeight: Math.min(240, menu.current.scrollHeight),
    });
    const style = anchoredPanelStyle(geometry, trigger);
    setPosition({ ...style, width: geometry.width, maxHeight: Math.min(240, style.maxHeight) });
  }, [anchor, place, options]);
  useEffect(() => {
    menu.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: 'nearest' });
  });
  const press = useRef<(event: KeyboardEvent) => void>(() => {});
  press.current = (event) => {
    if (event.isComposing) return;
    if (event.key === 'ArrowDown') setActive((active + 1) % options.length);
    else if (event.key === 'ArrowUp') setActive(active <= 0 ? options.length - 1 : active - 1);
    else if (event.key === 'Enter' && active >= 0) answer(active);
    else if (event.key === 'Escape') answer(null);
    else return;
    event.preventDefault();
    event.stopPropagation();
  };
  useEffect(() => {
    const field = keyboard?.current;
    const listener = (event: KeyboardEvent) => press.current(event);
    field?.addEventListener('keydown', listener, true);
    return () => field?.removeEventListener('keydown', listener, true);
  }, [keyboard]);
  return createPortal(
    <div
      ref={menu}
      className="mx-menu"
      role="listbox"
      aria-label={t('Suggestions')}
      style={position}
      onPointerDown={(event) => event.preventDefault()}
      onMouseDown={(event) => event.preventDefault()}
    >
      {options.map((option, index) => (
        <button
          // biome-ignore lint/suspicious/noArrayIndexKey: a list told anew is another list, mounted anew.
          key={index}
          type="button"
          role="option"
          className="mx-menu-item"
          aria-selected={false}
          data-active={index === active}
          tabIndex={-1}
          onMouseEnter={() => setActive(index)}
          onClick={() => answer(index)}
        >
          {option.detail ? (
            <span className="mx-menu-item-copy">
              <span>{option.label}</span>
              <small>{option.detail}</small>
            </span>
          ) : (
            <span>{option.label}</span>
          )}
        </button>
      ))}
    </div>,
    document.body
  );
}
