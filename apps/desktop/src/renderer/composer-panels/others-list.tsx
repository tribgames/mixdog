import { type ComponentProps, type ReactNode, type RefObject, useEffect, useRef } from 'react';
import { wrappedNavigationIndex } from '../list-navigation';
import { useWholeRowList } from '../whole-row-list';

const STOPS =
  ':is(button, input):not(:disabled, [aria-disabled="true"], .composer-island-close, .session-outputs-close, .mx-field-button)';

/** Up and Down go round what can be pressed in the panel that `part` stands in, from wherever in it the focus is. */
export function usePanelArrows(part: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    const panel = part.current?.closest<HTMLElement>('.composer-island-panel');
    if (!panel) return undefined;
    const move = (event: KeyboardEvent) => {
      if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
      const stops = [...panel.querySelectorAll<HTMLElement>(STOPS)];
      if (stops.length === 0) return;
      const down = event.key === 'ArrowDown';
      const at = stops.indexOf(document.activeElement as HTMLElement);
      event.preventDefault();
      stops[wrappedNavigationIndex(event.key, at < 0 && !down ? 0 : at, stops.length, down ? 1 : -1)].focus();
    };
    panel.addEventListener('keydown', move);
    return () => panel.removeEventListener('keydown', move);
  }, [part]);
}

/** The rows of an element's panel, as the agents' panel lists its own. */
export function PanelRowList({ label, children }: { label: string; children: ReactNode }) {
  const list = useRef<HTMLUListElement>(null);
  useWholeRowList(list);
  usePanelArrows(list);
  return (
    <ul
      ref={list}
      className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list"
      aria-label={label}
    >
      {children}
    </ul>
  );
}

/** One line: its sign, its name with what stands after it, its state at the end. `after` is a second button beside it. */
export function PanelRow({
  sign,
  name,
  more,
  state,
  after,
  itemClassName = '',
  ...button
}: {
  sign: ReactNode;
  name: string;
  more?: ReactNode;
  state: ReactNode;
  after?: ReactNode;
  itemClassName?: string;
} & Pick<ComponentProps<'button'>, 'title' | 'disabled' | 'aria-current' | 'onClick'>) {
  return (
    <li className={`composer-island-agent-item ${itemClassName}`}>
      <button type="button" className="schedules-row workflows-agent-summary-row agent-pool-row" {...button}>
        <span className="agent-row-ring" aria-hidden="true">
          {sign}
        </span>
        <span className="schedules-row-copy agent-pool-heading">
          <b className="agent-pool-name">{name}</b>
          {more}
        </span>
        <span className="agent-activity-status">{state}</span>
      </button>
      {after}
    </li>
  );
}

/** What a panel says in the place of its rows when it has none. */
export function PanelNote({ children }: { children: ReactNode }) {
  return (
    <div className="composer-island-pbody" role="status">
      {children}
    </div>
  );
}
