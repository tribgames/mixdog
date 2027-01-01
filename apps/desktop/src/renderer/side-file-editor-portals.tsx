import {
  createContext,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { moveInPage } from './move-in-page';
import { PersistentPanePortal } from './PaneSurfaceGate';
import { PaneDockExpandContext } from './pane-dock-chrome';
import { DownloadSessionContext } from './project-file-download';
import { DockOpenContext, SurfaceActiveContext } from './surface-activity';
import { useInFront } from './unseen';
import { EntryOnScreenContext } from './use-session-entry-trace';

/**
 * Side-dock file editors and conversations' Visualize panels live here, one per
 * file or conversation, and are moved into the slot their pane draws for them
 * (PersistentPanePortal): a tab's file tabs going behind another tab's, a New
 * Task draft becoming its session, or the tab moving to another pane re-homes
 * the slot, never what is in it, so an edit in progress (text, undo, cursor) or
 * a page half filled in stays as it is.
 */
type Registration = {
  slotId: string;
  node: ReactNode;
  /** What is drawn in it is the one its panel shows. */
  active: boolean;
  /** And nothing hides that panel. */
  inFront: boolean;
  /** What the slot's own place says to what is drawn in it. */
  place: SlotPlace;
  onFocusPane?: () => void;
  /** Overrides the host's own rule (SideFileEditorPortals). */
  kept?: () => boolean;
  slot: object;
  /** No slot holds it: kept until it lets go of itself or is no longer `kept`. */
  parked: boolean;
  letGo?: () => void;
};

interface SlotPlace {
  downloadSession: string;
  active: boolean;
  onScreen: boolean;
  dockOpen: boolean | null;
  dockExpand: React.ContextType<typeof PaneDockExpandContext>;
}

const registrations = new Map<string, Registration>();
let snapshot: readonly (readonly [string, Registration])[] = [];
const listeners = new Set<() => void>();

function publish(): void {
  snapshot = [...registrations];
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

const readSnapshot = () => snapshot;

/** While nobody can see it: lets go of the whole surface, for one that has nothing left to keep. Null in front, and for a
 *  session panel in any slot. */
export const ParkedSurfaceContext = createContext<(() => void) | null>(null);

/** Takes what stands in a slot that goes away to a place of its own, at the size it has: a frame taken out of the document,
 *  even for a moment, loads again. */
function parkSurfaces(slot: HTMLElement): void {
  let park = document.getElementById('parked-surfaces');
  if (!park) {
    park = document.createElement('div');
    park.id = 'parked-surfaces';
    park.setAttribute('inert', '');
    park.setAttribute('aria-hidden', 'true');
    document.body.append(park);
  }
  for (const empty of [...park.children].filter((place) => !place.firstChild)) empty.remove();
  const { width, height } = slot.getBoundingClientRect();
  for (const surface of [...slot.children]) {
    const place = document.createElement('div');
    // Out of a hidden slot it has no size: laid out at another one it would lose its place.
    place.style.cssText = width && height ? `width:${width}px;height:${height}px` : 'display:none';
    park.append(place);
    moveInPage(surface, place);
  }
}

/** Whether `next` is out of sight, where `last` already was. */
function stillHidden(last: Registration, next: Registration): boolean {
  return (
    !next.inFront &&
    !last.inFront &&
    last.slot === next.slot &&
    last.slotId === next.slotId &&
    last.active === next.active &&
    last.place.active === next.place.active &&
    last.place.onScreen === next.place.onScreen &&
    last.place.dockOpen === next.place.dockOpen
  );
}

/** Draws `node` in whatever slot of `surfaceKey` is mounted, and keeps it once none is. Off screen it stays as it was last
 *  drawn: every draw of its pane would otherwise draw it again. It takes the current as it is shown. `onlySeen`: it may let
 *  go of itself whenever it is out of sight, and is not there until it is (again) shown. */
function useSurfaceSlot(
  surfaceKey: string,
  slot: RefObject<HTMLElement | null>,
  registration: Pick<Registration, 'slotId' | 'node' | 'active' | 'onFocusPane' | 'kept'>,
  onlySeen = false
): void {
  const [owner] = useState(() => ({}));
  const inFront = useInFront(registration.active);
  const place: SlotPlace = {
    downloadSession: useContext(DownloadSessionContext),
    active: useContext(SurfaceActiveContext),
    onScreen: useContext(EntryOnScreenContext),
    dockOpen: useContext(DockOpenContext),
    dockExpand: useContext(PaneDockExpandContext),
  };
  const letGo = useCallback(() => {
    if (registrations.get(surfaceKey)?.slot !== owner) return;
    registrations.delete(surfaceKey);
    publish();
  }, [surfaceKey, owner]);
  useLayoutEffect(() => {
    const last = registrations.get(surfaceKey);
    if (!last && onlySeen && !inFront) return;
    const next: Registration = {
      ...registration,
      inFront,
      place,
      slot: owner,
      parked: false,
      letGo: onlySeen && !inFront ? letGo : undefined,
    };
    if (last && stillHidden(last, next)) return;
    registrations.set(surfaceKey, next);
    publish();
  });
  useLayoutEffect(() => {
    const element = slot.current;
    return () => {
      if (element) parkSurfaces(element);
      // The surface's slot in its new place registers in this same commit, or
      // in a commit right after it; one no slot took back is let go of by the
      // host unless it must be kept.
      window.setTimeout(() => {
        const last = registrations.get(surfaceKey);
        if (last?.slot !== owner) return;
        registrations.set(surfaceKey, { ...last, parked: true, letGo });
        publish();
      }, 0);
    };
  }, [surfaceKey, owner, slot, letGo]);
}

/** The pane's place for one file's editor (`editorKey`: the file's key). */
export function SideFileEditorSlot({
  editorKey,
  slotId,
  shown,
  active,
  onlySeen,
  onFocusPane,
  children,
}: {
  editorKey: string;
  slotId: string;
  /** Its tab is the one in front. */
  shown: boolean;
  /** So are the files, in an open dock. */
  active: boolean;
  /** A preview, which holds nothing of the user's: there from when it is first shown, gone a while after it last was. An
   *  editor stands as long as its tab does. */
  onlySeen?: boolean;
  /** Focuses this slot's pane on a click inside the editor (absent while focused). */
  onFocusPane?: () => void;
  children: ReactNode;
}) {
  const slot = useRef<HTMLDivElement>(null);
  useSurfaceSlot(editorKey, slot, { slotId, node: children, active, onFocusPane }, onlySeen);
  return <div ref={slot} id={slotId} className="pane-side-file-tab" hidden={!shown} />;
}

/** The pane's place for the panel of one conversation. While another conversation is on screen the panel stays as it was,
 *  until it lets go of itself (ParkedSurfaceContext) or is no longer `kept`. */
export function SessionPanelSlot({
  panelKey,
  leafId,
  active,
  kept,
  onFocusPane,
  children,
}: {
  panelKey: string;
  leafId: string;
  active: boolean;
  kept(): boolean;
  onFocusPane(): void;
  children: ReactNode;
}) {
  const slot = useRef<HTMLDivElement>(null);
  const slotId = `session-panel-slot:${leafId}:${panelKey}`;
  useSurfaceSlot(panelKey, slot, { slotId, node: children, active, onFocusPane, kept });
  return <div ref={slot} id={slotId} className="session-panel-slot" />;
}

/** Every side-dock file editor and session panel, each in the slot its pane
 *  draws for it. One no slot holds (its pane's dock body is not drawn) stays
 *  while it is `kept`, here for the editors of files a dock still holds, so it
 *  is the same one when a slot takes it again. */
export function SideFileEditorPortals({ kept }: { kept(editorKey: string): boolean }) {
  const entries = useSyncExternalStore(subscribe, readSnapshot, readSnapshot);
  useEffect(() => {
    for (const [key, { parked, letGo, kept: own }] of [...registrations])
      if (parked && !(own ? own() : kept(key))) letGo?.();
  });
  return entries.map(([key, { slotId, node, place, onFocusPane, parked, letGo }]) => (
    <PersistentPanePortal
      key={key}
      targetId={slotId}
      parked={parked}
      className="side-file-persistent-surface"
      onPointerDownCapture={
        onFocusPane
          ? (event) => {
              if (event.button === 0) onFocusPane();
            }
          : undefined
      }
    >
      <DownloadSessionContext.Provider value={place.downloadSession}>
        <SurfaceActiveContext.Provider value={place.active && !parked}>
          <EntryOnScreenContext.Provider value={place.onScreen}>
            <DockOpenContext.Provider value={place.dockOpen}>
              <PaneDockExpandContext.Provider value={place.dockExpand}>
                <ParkedSurfaceContext.Provider value={letGo ?? null}>{node}</ParkedSurfaceContext.Provider>
              </PaneDockExpandContext.Provider>
            </DockOpenContext.Provider>
          </EntryOnScreenContext.Provider>
        </SurfaceActiveContext.Provider>
      </DownloadSessionContext.Provider>
    </PersistentPanePortal>
  ));
}
