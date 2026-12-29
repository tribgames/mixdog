// biome-ignore-all lint/a11y/useSemanticElements: rows of one grid, drawn while one scrolls; a <table> lays its own out
// biome-ignore-all lint/a11y/useFocusableInteractive: a table's parts are read, not operated
import { Check } from 'lucide-react';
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

import { t } from '../i18n';
import { modelRouteDisplayParts, ProviderIcon } from '../provider-display';
import { Button } from '../ui/primitives';
import { uiNumber } from '../ui-format';
import { makerMark, type Move, statsInk, statsModelName } from './stats-figures';

export interface StatsLayout {
  phone: boolean;
  /** A phone that has the menu beside the page. */
  small: boolean;
  /** No room for a name and its effort on one line: a phone, or a window of about 800 px. */
  tight: boolean;
  /** A window of about 990 px. */
  slim: boolean;
  /** The room of the page's content, in px. */
  width: number;
  height: number;
}

export const LayoutContext = createContext<StatsLayout>({
  phone: false,
  small: false,
  tight: false,
  slim: false,
  width: 710,
  height: 663,
});
export const useStatsLayout = () => useContext(LayoutContext);

/** While the figures load the page stands as it will, its words as bars. */
export const LoadingContext = createContext(false);

export function Word({ children }: { children: ReactNode }) {
  return useContext(LoadingContext) ? (
    <i className="pubstats-bone">
      <span>{children}</span>
    </i>
  ) : (
    children
  );
}

export const inked = (ink: string, more?: Record<string, string | number>) =>
  ({ '--ink': ink, ...more }) as CSSProperties;

export const modelEffort = (effort: string) => modelRouteDisplayParts('', effort).effort;

export function ModelMark({ maker, model, size = 28 }: { maker: string; model: string; size?: number }) {
  const icon = makerMark(maker);
  return (
    <span className="pubstats-tile" style={inked(statsInk(maker), { '--s': `${size}px` })} aria-hidden="true">
      {icon ? <ProviderIcon provider={icon} width={size} height={size} /> : <b>{statsModelName(model).charAt(0)}</b>}
    </span>
  );
}

export function ModelName({
  model,
  effort,
  opens = false,
}: {
  model: string;
  effort?: string;
  /** Its row is pressed for more; the name is the button for whoever has no pointer. */
  opens?: boolean;
}) {
  const name = <Word>{statsModelName(model)}</Word>;
  return (
    <span className="pubstats-name">
      <b>{opens ? <button type="button">{name}</button> : name}</b>
      {effort && (
        <small>
          <Word>{modelEffort(effort)}</Word>
        </small>
      )}
    </span>
  );
}

/** How far something went up or down since the period before. */
export function Moved({ move }: { move: Move }) {
  if (move === undefined) return null;
  const far = Math.abs(move ?? 0);
  return (
    <i className="pubstats-moved" data-none={move === 0 ? '' : undefined}>
      {move === null ? (
        t('Statistics: New')
      ) : far ? (
        <>
          <svg width="7" height="6" viewBox="0 0 7 6" aria-hidden="true">
            <path fill="currentColor" d={move > 0 ? 'M3.5 0 7 6H0z' : 'M3.5 6 0 0h7z'} />
          </svg>
          <span className="sr-only">{move > 0 ? '+' : '−'}</span>
          {uiNumber(far)}
        </>
      ) : (
        '–'
      )}
    </i>
  );
}

export function Rank({ rank, move }: { rank: number; move?: Move }) {
  return (
    <span className="pubstats-rank">
      <b>
        <Word>{rank}</Word>
      </b>
      <Moved move={move} />
    </span>
  );
}

/** The figures in what a language makes of one: its digits, with what parts them, and a sign before them. */
const FIGURES = /((?:[+−]|\p{Nd}+(?:[.,’\u00a0\u202f]\p{Nd}+)*|—)+)/u;

/** A figure with its units small beside it. */
export function Big({ children }: { children: string }) {
  return (
    <strong>
      <Word>
        {children.split(FIGURES).map((part, index) =>
          index % 2 || !part.trim() ? (
            part
          ) : (
            // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one figure
            <small key={index} data-gap={part.endsWith(' ') ? '' : undefined}>
              {part.trim()}
            </small>
          )
        )}
      </Word>
    </strong>
  );
}

/** One place, one width: what is in use says so there, what is not has its button there, and it stays empty while that is
 *  not known and where nothing can be done. */
export function Act({
  used,
  label,
  name,
  busy,
  disabled,
  onPress,
}: {
  used?: boolean;
  label: string;
  /** What it is about, for whoever does not see the row. */
  name: string;
  busy?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  if (useContext(LoadingContext) || used === undefined) return <span className="pubstats-act" />;
  if (used) {
    return (
      <span className="pubstats-act">
        <Check size={14} strokeWidth={1.5} aria-hidden="true" />
        {t('In use')}
      </span>
    );
  }
  return (
    <span className="pubstats-act">
      <Button
        variant="quiet"
        size="sm"
        busy={busy}
        disabled={disabled}
        aria-label={`${name} ${label}`}
        onClick={onPress}
      >
        {label}
      </Button>
    </span>
  );
}

/** What stands above the word of a page without figures, where that page alone fills the window (web/). */
export const EmptyMarkContext = createContext<ReactNode>(null);

export function Empty({ text, action, onAction }: { text: string; action?: string; onAction?(): void }) {
  return (
    <div className="pubstats-empty">
      {useContext(EmptyMarkContext)}
      <p>{text}</p>
      {action && (
        <Button variant="quiet" size="sm" onClick={onAction}>
          {action}
        </Button>
      )}
    </div>
  );
}
export const NoFigures = () => <Empty text={t('Collecting data')} />;

// ── the page that scrolls, and the lists in it ──

interface Scroller {
  box: RefObject<HTMLDivElement | null>;
  followers: Set<() => void>;
}
export const ScrollerContext = createContext<Scroller | null>(null);

/** The page runs to the lower edge of the window, and fades there while more of it waits. */
export function StatsScroller({ children }: { children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const fade = useRef<HTMLDivElement>(null);
  const [followers] = useState(() => new Set<() => void>());
  const [scroller] = useState<Scroller>({ box, followers });
  const mark = () => {
    const page = box.current;
    if (page) fade.current?.toggleAttribute('data-end', page.scrollTop + page.clientHeight >= page.scrollHeight - 4);
  };
  useLayoutEffect(mark);
  return (
    <ScrollerContext.Provider value={scroller}>
      <div
        ref={box}
        className="pubstats-scroll"
        onScroll={() => {
          for (const follow of followers) follow();
          mark();
        }}
      >
        {children}
      </div>
      <div ref={fade} className="pubstats-fade" aria-hidden="true" />
    </ScrollerContext.Provider>
  );
}

export const LIST_ROW = 51;
/** Rows drawn beyond the ones in sight. */
const AHEAD = 12;

/** A ranked list: one grid for the head and the rows. The head stays; the rows are drawn as one goes down to them, and
 *  the rest is height until then. */
export function StatsList({
  label,
  cols,
  heads,
  count,
  row,
  onRow,
  className = '',
}: {
  label: string;
  cols: string;
  heads: ReactNode;
  count: number;
  row(index: number): ReactNode;
  /** What pressing a row does; a button in it does the same. */
  onRow?(index: number): (() => void) | undefined;
  className?: string;
}) {
  const scroller = useContext(ScrollerContext);
  const [drawn, setDrawn] = useState(AHEAD * 2);
  useLayoutEffect(() => {
    if (!scroller) return undefined;
    const follow = () => {
      const page = scroller.box.current;
      if (!page) return;
      const seen = Math.ceil((page.scrollTop + page.clientHeight) / LIST_ROW);
      setDrawn((now) => (seen + AHEAD / 2 > now ? seen + AHEAD : now));
    };
    follow();
    scroller.followers.add(follow);
    return () => {
      scroller.followers.delete(follow);
    };
  }, [scroller]);
  const shown = Math.min(count, drawn);
  return (
    <div
      className={`pubstats-list ${className}`.trim()}
      role="table"
      aria-label={label}
      aria-rowcount={count + 1}
      style={{ '--cols': cols } as CSSProperties}
    >
      <div className="pubstats-list-head" role="row">
        {heads}
      </div>
      <div role="rowgroup">
        {Array.from({ length: shown }, (_, index) => {
          const press = onRow?.(index);
          return (
            // biome-ignore lint/a11y/useKeyWithClickEvents: the button in the row answers to the keys
            <div
              // biome-ignore lint/suspicious/noArrayIndexKey: a row is its place in the ranking
              key={index}
              className="pubstats-row"
              role="row"
              aria-rowindex={index + 2}
              data-press={press ? '' : undefined}
              onClick={press}
            >
              {row(index)}
            </div>
          );
        })}
        {shown < count && <div style={{ height: (count - shown) * LIST_ROW }} aria-hidden="true" />}
      </div>
    </div>
  );
}

/** What a figure's name means, as the app's own tooltip: on something that does more when it is pressed. */
export const hinted = (tip: string) => ({ 'data-tooltip': tip });
/** The same on a word that only tells: there a press shows it, too, as a finger points at nothing. */
export const told = (tip: string) => ({ ...hinted(tip), 'data-tooltip-press': '' });

export function Head({ children, className, tip }: { children?: ReactNode; className?: string; tip?: string }) {
  return (
    <span role="columnheader" className={className}>
      {tip ? (
        // biome-ignore lint/a11y/noNoninteractiveTabindex: it says more once it is reached
        <span tabIndex={0} {...told(tip)}>
          {children}
        </span>
      ) : (
        children
      )}
    </span>
  );
}
export function Cell({
  children,
  className,
  style,
}: {
  children?: ReactNode;
  className?: string;
  style?: CSSProperties;
}) {
  return (
    <span role="cell" className={className} style={style}>
      {children}
    </span>
  );
}
