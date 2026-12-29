import {
  createContext,
  type ReactNode,
  type RefObject,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { PersistentPanePortal } from './PaneSurfaceGate';
import { PaneDockExpandContext } from './pane-dock-chrome';
import { DownloadSessionContext } from './project-file-download';
import { DockOpenContext, SurfaceActiveContext } from './surface-activity';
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
  /** What the slot's own place says to what is drawn in it. */
  place: SlotPlace;
  onFocusPane?: () => void;
  /** Overrides the host's own rule (SideFileEditorPortals). */
  kept?: () => boolean;
  slot: object;
  /** Set once no slot holds it: kept, unseen, until it lets go of itself or is no longer `kept`. */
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

/** While no slot shows it: lets go of the whole surface, for one that has nothing left to keep. Null in a slot. */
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
    const mover = place as HTMLElement & { moveBefore?(node: Node, child: Node | null): void };
    if (mover.moveBefore && surface.isConnected) mover.moveBefore(surface, null);
    else place.append(surface);
  }
}

/** Draws `node` in whatever slot of `surfaceKey` is mounted, and keeps it once none is. */
function useSurfaceSlot(
  surfaceKey: string,
  slot: RefObject<HTMLElement | null>,
  registration: Pick<Registration, 'slotId' | 'node' | 'onFocusPane' | 'kept'>
): void {
  const [owner] = useState(() => ({}));
  const place: SlotPlace = {
    downloadSession: useContext(DownloadSessionContext),
    active: useContext(SurfaceActiveContext),
    onScreen: useContext(EntryOnScreenContext),
    dockOpen: useContext(DockOpenContext),
    dockExpand: useContext(PaneDockExpandContext),
  };
  useLayoutEffect(() => {
    registrations.set(surfaceKey, { ...registration, place, slot: owner });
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
        const letGo = () => {
          if (registrations.get(surfaceKey)?.slot !== owner) return;
          registrations.delete(surfaceKey);
          publish();
        };
        registrations.set(surfaceKey, { ...last, letGo });
        publish();
      }, 0);
    };
  }, [surfaceKey, owner, slot]);
}

/** The pane's place for one file's editor (`editorKey`: the file's key). */
export function SideFileEditorSlot({
  editorKey,
  slotId,
  shown,
  onFocusPane,
  children,
}: {
  editorKey: string;
  slotId: string;
  shown: boolean;
  /** Focuses this slot's pane on a click inside the editor (absent while focused). */
  onFocusPane?: () => void;
  children: ReactNode;
}) {
  const slot = useRef<HTMLDivElement>(null);
  useSurfaceSlot(editorKey, slot, { slotId, node: children, onFocusPane });
  return <div ref={slot} id={slotId} className="pane-side-file-tab" hidden={!shown} />;
}

/** The pane's place for the panel of one conversation. While another conversation is on screen the panel stays as it was,
 *  until it lets go of itself (ParkedSurfaceContext) or is no longer `kept`. */
export function SessionPanelSlot({
  panelKey,
  leafId,
  kept,
  onFocusPane,
  children,
}: {
  panelKey: string;
  leafId: string;
  kept(): boolean;
  onFocusPane(): void;
  children: ReactNode;
}) {
  const slot = useRef<HTMLDivElement>(null);
  const slotId = `session-panel-slot:${leafId}:${panelKey}`;
  useSurfaceSlot(panelKey, slot, { slotId, node: children, onFocusPane, kept });
  return <div ref={slot} id={slotId} className="session-panel-slot" />;
}

/** Every side-dock file editor and session panel, each in the slot its pane
 *  draws for it. One no slot holds (its pane's dock body is not drawn) stays
 *  while it is `kept`, here for the editors of files a dock still holds, so it
 *  is the same one when a slot takes it again. */
export function SideFileEditorPortals({ kept }: { kept(editorKey: string): boolean }) {
  const entries = useSyncExternalStore(subscribe, readSnapshot, readSnapshot);
  useEffect(() => {
    for (const [key, { letGo, kept: own }] of [...registrations]) if (letGo && !(own ? own() : kept(key))) letGo();
  });
  return entries.map(([key, { slotId, node, place, onFocusPane, letGo }]) => (
    <PersistentPanePortal
      key={key}
      targetId={slotId}
      parked={letGo !== undefined}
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
        <SurfaceActiveContext.Provider value={place.active && !letGo}>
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
