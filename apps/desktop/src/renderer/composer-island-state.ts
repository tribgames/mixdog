import {
  createContext,
  createElement,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
  useCallback,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';

/** The panel of its own that a composer's element opens (composer-panels/registry.ts), by the element pressed. */
export type ComposerPanelTab = `panel:${string}`;

/** The island's expandable tabs. Only one is open at a time; the files
 *  segment opens the pane's side dock instead, and is a tab only where the
 *  surface has no dock. */
export type ComposerIslandTab =
  | ''
  | 'goal'
  | 'agents'
  | 'shells'
  | 'files'
  | 'files-menu'
  | 'branch'
  | 'git'
  | 'resume'
  | ComposerPanelTab;

export const panelTab = (element: string): ComposerPanelTab => `panel:${element}`;
/** The element whose panel the tab is; '' for the island's own tabs. */
export const panelElement = (tab: ComposerIslandTab): string => (tab.startsWith('panel:') ? tab.slice(6) : '');

export type IslandTabState = [ComposerIslandTab, Dispatch<SetStateAction<ComposerIslandTab>>];
const IslandTabsContext = createContext<IslandTabState | null>(null);

/** Closes the open panel of an element, or only the panel of one of `elements`; whether it did. It stays the same, so what
 *  asks for it renders for no panel. */
export type CloseComposerPanel = (elements?: readonly string[]) => boolean;
const ClosePanelContext = createContext<CloseComposerPanel>(() => false);
export const useCloseComposerPanel = (): CloseComposerPanel => useContext(ClosePanelContext);

/** The open tab of one composer, shared by its island and by the elements that open a panel over it from any zone. Another
 *  `scope` (a conversation) starts with none open. `offered` is false where there is no island to open one over.
 *  A `question` that arrives stands under an element's panel, which closes for it; an approval (`card`) stands in the
 *  island in its place, so none opens until it is answered. */
export function ComposerIslandTabs({
  scope,
  offered = true,
  question = '',
  card = false,
  children,
}: {
  scope: string;
  offered?: boolean;
  question?: string;
  card?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState<{ scope: string; tab: ComposerIslandTab }>({ scope, tab: '' });
  const setExpanded = useCallback(
    (next: SetStateAction<ComposerIslandTab>) =>
      setOpen((current) => {
        const shown = current.scope === scope ? current.tab : '';
        const tab = typeof next === 'function' ? next(shown) : next;
        return tab === shown ? current : { scope, tab };
      }),
    [scope]
  );
  const expanded = open.scope === scope ? open.tab : '';
  const latest = useRef({ expanded, setExpanded });
  latest.current = { expanded, setExpanded };
  const closePanel = useCallback<CloseComposerPanel>((elements) => {
    const open = panelElement(latest.current.expanded);
    if (!open || (elements && !elements.includes(open))) return false;
    latest.current.setExpanded('');
    return true;
  }, []);
  useLayoutEffect(() => {
    if (question) closePanel();
  }, [question, closePanel]);
  useLayoutEffect(() => {
    if (card && expanded) closePanel();
  }, [card, expanded, closePanel]);
  const value = useMemo<IslandTabState>(() => [expanded, setExpanded], [expanded, setExpanded]);
  return createElement(
    ClosePanelContext.Provider,
    { value: closePanel },
    createElement(IslandTabsContext.Provider, { value: offered ? value : null }, children)
  );
}

/** Null where nothing shares one (an element on its own, a composer without an island). */
export const useSharedIslandTabs = (): IslandTabState | null => useContext(IslandTabsContext);

/** An island standing alone keeps its own. */
export function useIslandTabs(): IslandTabState {
  const own = useState<ComposerIslandTab>('');
  return useSharedIslandTabs() ?? own;
}

/** What the island draws: its pill of segments, the open tab, or a card or notice in the place of both. */
export type ComposerIslandMode = 'pill' | 'panel' | 'approval' | 'flash';

export const ComposerIslandContext = createContext<{
  expanded: ComposerIslandTab;
  mode: ComposerIslandMode;
  setExpanded: Dispatch<SetStateAction<ComposerIslandTab>>;
  /** Where a tab is drawn on a PC, wherever in the composer its segment stands. The phone's opens in the pill, beside its
   *  segment (undefined). */
  tabHost?: HTMLElement;
} | null>(null);

/** True around a segment that stands in another zone of the composer: it stays while the island shows something else. */
export const OutsideIslandContext = createContext(false);

/** A segment's tab, where the island draws it. */
export function IslandTab({ children }: { children: ReactNode }): ReactNode {
  const host = useContext(ComposerIslandContext)?.tabHost;
  return host ? createPortal(children, host) : children;
}

/** Whether a press belongs to the open tab: one in the island, or on the segment that opened it, which closes it by
 *  itself, wherever that one stands. An element of this composer with a panel of its own closes or replaces it too. */
export function pressInIsland(target: EventTarget | null, island: Element | null | undefined): boolean {
  if (!(target instanceof Node)) return false;
  if (island?.contains(target)) return true;
  const element = target.nodeType === Node.ELEMENT_NODE ? (target as Element) : target.parentElement;
  const trigger = element?.closest('[data-panel-trigger]');
  if (trigger) return trigger.closest('.composer-region') === (island?.closest('.composer-region') ?? null);
  const segment = element?.closest('.composer-zone :is(.composer-island-seg, .session-goal-trigger)');
  return Boolean(
    segment && (segment.matches('[aria-expanded="true"]') || segment.querySelector('[aria-expanded="true"]'))
  );
}

/** A segment whose presence still waits on a read (the session's branch menu, its changes, the repository status) and that
 *  has no last known value to show: a mark that takes no room in the pill. The slot keeps its height for it
 *  (useIslandSlotPresence). */
export function IslandSegmentPending({
  kind,
  holdEntry = false,
}: {
  kind: 'branch' | 'files' | 'git';
  holdEntry?: boolean;
}) {
  return createElement('span', {
    hidden: true,
    'data-island-pending': kind,
    ...(holdEntry ? { 'data-entry-pending': '' } : {}),
  });
}

/** The composer region the overlay bot stands in (the focused pane's) and the
 *  width (CSS px) it takes at the card's right end; 0 when none. */
let petReserve: { region: Element | null; width: number } = { region: null, width: 0 };
const petReserveListeners = new Set<() => void>();

/** Set by the overlay's publisher (desktop-pet-publisher.tsx) from main's
 *  app layout; listeners hear only a change. */
export function setPetIslandReserve(region: Element | null, width: number): void {
  const next = width > 0 && region ? { region, width } : { region: null, width: 0 };
  if (next.region === petReserve.region && next.width === petReserve.width) return;
  petReserve = next;
  for (const listener of [...petReserveListeners]) listener();
}

/** The width the bot takes beside `island`: only the island in the bot's
 *  composer region gives way to it. */
export function petIslandReserveFor(island: Element): number {
  return petReserve.region?.contains(island) ? petReserve.width : 0;
}

export function subscribePetIslandReserve(listener: () => void): () => void {
  petReserveListeners.add(listener);
  return () => petReserveListeners.delete(listener);
}

/** Whether a segment's button and its open tab are drawn: an approval or a notice hides both, any open tab the button;
 *  outside the island the button stays. */
export function useIslandSegmentShown(open: boolean): { button: boolean; tab: boolean } {
  const mode = useContext(ComposerIslandContext)?.mode ?? (open ? 'panel' : 'pill');
  const outside = useContext(OutsideIslandContext);
  return { button: outside || mode === 'pill', tab: open && mode === 'panel' };
}

/** Open state of one island tab. Inside the composer island the island owns
 *  it (one open tab at a time); a segment rendered on its own keeps it local. */
export function useComposerIslandTab(tab: Exclude<ComposerIslandTab, ''>): [boolean, (open: boolean) => void] {
  const island = useContext(ComposerIslandContext);
  const [localOpen, setLocalOpen] = useState(false);
  if (!island) return [localOpen, setLocalOpen];
  return [
    island.expanded === tab,
    (open) => {
      if (open) island.setExpanded(tab);
      // Against the current tab, not this render's: a close that lands after
      // another tab opened (an unmounting segment) leaves that tab open.
      else island.setExpanded((current) => (current === tab ? '' : current));
    },
  ];
}
