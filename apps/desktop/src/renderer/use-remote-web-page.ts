// The PC page in the phone's browser panel (docs/remote-web-page.md §5): which tab of the strip it stands in, when it opens
// instead of the picture stream, and what the PC's browser is told when the picture comes back.
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';

import { readWebPageUrl } from '../shared/remote-web-page';
import type { DesktopBrowserTab } from '../shared/contract';
import { onHostPageRevealed, requestedBrowserAddress } from './browser-page-request';
import { borrowedBrowserTab } from './browser-pane-borrowed-tab';
import { browserTakeoverPending, onBrowserTakeoverChange } from './browser-takeover-input';
import { onWebPageReset } from './remote-web-page-frames';
import {
  createWebPageController,
  webPageOffer,
  type WebPageController,
  type WebPageView,
} from './remote-web-page-state';

/** The strip's tab of a page that no tab of the PC stands for. */
const OWN_TAB = 'web-page';

interface Held {
  /** The PC's tab the page stands in, or {@link OWN_TAB}. */
  tab: string;
  url: string;
  title: string;
  /** The panel closed over it: it opens again with the panel. */
  resume: boolean;
}

/** Kept apart from the panel, which goes with its conversation's surface. */
interface Memory {
  /** The one page of this panel, open or left for another tab. */
  held: Held | null;
  /** The tabs the person sees in the PC's browser by choice. */
  pictures: Set<string>;
}
const memories = new Map<string, Memory>();
const memoryOf = (sessionId: string): Memory => {
  let memory = memories.get(sessionId);
  if (!memory) {
    memory = { held: null, pictures: new Set() };
    memories.set(sessionId, memory);
  }
  return memory;
};

// The tabs of a PC this phone is no longer paired with, or not in this pairing.
onWebPageReset(() => memories.clear());

/** The session whose pages the panel of the conversation `viewer` shows. */
const pagesOf = (viewer: string): string => borrowedBrowserTab(viewer)?.ownerSessionId ?? viewer;
onHostPageRevealed((viewer) => {
  const held = memories.get(pagesOf(viewer))?.held;
  if (held) held.resume = false;
});

export interface RemoteWebPage {
  view: WebPageView;
  controller: WebPageController;
  /** The picture stream is what the panel shows. */
  picture: boolean;
  /** The picture stream is asked for: not under a page, nor in the moment before one that is to open with the panel. */
  streaming: boolean;
  /** Whether `url` would open here as a page, as far as is known. */
  opens(url: string): boolean;
}

const noOffer = { subscribe: () => () => undefined, get: () => false };

/** The page itself, before the panel's own hooks: they run for the picture only. Never a page but on the phone's surface. */
export function useRemoteWebPage({
  phone,
  active,
  sessionId,
  ownerSessionId,
}: {
  phone: boolean;
  active: boolean;
  sessionId: string;
  /** The PC page the picture streams. */
  ownerSessionId: string;
}): RemoteWebPage {
  const [controller] = useState(() =>
    createWebPageController({
      openExternal: (url) => void window.mixdogDesktop?.openExternal(url).catch(() => undefined),
    })
  );
  useEffect(() => controller.connect(), [controller]);
  const view = useSyncExternalStore(controller.subscribe, controller.get);
  const picture = view.view === 'picture';
  const next = (): string | null => {
    const { held, pictures } = memoryOf(sessionId);
    return requestedBrowserAddress(sessionId) ?? (held?.resume && !pictures.has(held.tab) ? held.url : null);
  };
  const opens = (url: string): boolean => phone && controller.opens(url) && !browserTakeoverPending(ownerSessionId);
  const url = active && picture ? next() : null;
  return { view, controller, picture, streaming: active && picture && !(url && opens(url)), opens };
}

export function useRemoteWebPageTabs({
  page: { view, controller, picture },
  phone,
  active,
  sessionId,
  ownerSessionId,
  pcTabs,
  streamId,
  pictureFrame,
  selectPcTab,
  openOnPc,
}: {
  page: RemoteWebPage;
  phone: boolean;
  active: boolean;
  sessionId: string;
  /** The PC page the picture streams. */
  ownerSessionId: string;
  pcTabs: DesktopBrowserTab[];
  streamId: string;
  /** The picture's last frame. */
  pictureFrame: { url: string } | null;
  selectPcTab(id: string): void;
  /** The PC's browser opens `url`, in a tab of its own when `newTab`. */
  openOnPc(url: string, newTab: boolean): void;
}) {
  const [, count] = useState(0);
  const redraw = (): void => count((times) => times + 1);
  const pictureUrl = pictureFrame?.url ?? '';
  const pictureIsLocal = readWebPageUrl(pictureUrl) !== null;
  // Whether both ends offer pages of the PC: asked only where one is.
  const offer = phone && pictureIsLocal ? webPageOffer : noOffer;
  const offered = useSyncExternalStore(offer.subscribe, offer.get);
  const memory = memoryOf(sessionId);
  const held = memory.held;
  if (held && !picture) {
    held.url = view.url;
    held.title = view.title;
  }
  const pcTab = pcTabs.find((tab) => tab.active)?.id ?? streamId;
  /** The PC's tab on its way to the picture, and what it opens there. */
  const moving = useRef<{ tab: string; url: string } | null>(null);
  const handedOver = useSyncExternalStore(onBrowserTakeoverChange, () => browserTakeoverPending(ownerSessionId));

  /** Opens `url` as a page in `tab`; false when it is the picture stream's. */
  const openIn = (tab: string, url: string): boolean => {
    if (!phone || handedOver || memory.pictures.has(tab) || !controller.open(url)) {
      // The picture may have been held back for it.
      redraw();
      return false;
    }
    moving.current = null;
    memory.held = { tab, url, title: '', resume: false };
    return true;
  };
  const shownTab = picture || !held ? pcTab : held.tab;
  /** The panel opened and what its tab shows is not known yet: only a frame later than `before` says it. */
  const opening = useRef<{ before: { url: string } | null } | null>(null);
  const open = (url: string, newTab: boolean): boolean => {
    opening.current = null;
    return openIn(newTab ? OWN_TAB : shownTab, url);
  };

  /** The PC's own tab is what is shown: a page left in it is over. */
  const seenOnPc = (): void => {
    if (memory.held?.tab !== pcTab) return;
    memory.held = null;
    redraw();
  };

  /** A tapped link names no tab. It takes the shown one when that is a page, or the PC's tab of the same address; any other, and
   *  one seen in the PC's browser by choice, stays as it is beside it. */
  const openLink = (url: string, newTab: boolean): boolean => {
    opening.current = null;
    const address = readWebPageUrl(url)?.address;
    const same = address !== undefined && readWebPageUrl(pictureUrl)?.address === address;
    let tab = same && !memory.pictures.has(pcTab) ? pcTab : OWN_TAB;
    if (memory.held && (memory.held.resume || controller.get().view !== 'picture')) tab = memory.held.tab;
    if (memory.held) memory.held.resume = false;
    return openIn(newTab ? OWN_TAB : tab, url);
  };

  /** The address of a page the person sees in the PC's browser by choice, until the PC's tab with it is known. */
  const choice = useRef<string | undefined>(undefined);
  const latest = useRef({ openOnPc, openIn, selectPcTab, seenOnPc, pcTab });
  latest.current = { openOnPc, openIn, selectPcTab, seenOnPc, pcTab };
  const { handoff } = view;
  useEffect(() => {
    if (handoff === null) return;
    const url = controller.takeHandoff();
    const tab = memory.held?.tab;
    memory.held = null;
    if (!url) return;
    // Before the PC told its tabs a page stands in the one the stream is of.
    if (!tab || tab === OWN_TAB || tab === latest.current.pcTab || tab === streamId)
      latest.current.openOnPc(url, tab === OWN_TAB);
    else {
      moving.current = { tab, url };
      latest.current.selectPcTab(tab);
    }
  }, [handoff, controller, memory, streamId]);
  useEffect(() => {
    if (!moving.current) return;
    const { tab, url } = moving.current;
    const gone = pcTabs.length > 0 && !pcTabs.some(({ id }) => id === tab);
    if (pcTab !== tab && !gone) return;
    moving.current = null;
    latest.current.openOnPc(url, gone);
  }, [pcTab, pcTabs]);
  const pcAddress = readWebPageUrl(pcTabs.find((tab) => tab.active)?.url ?? '')?.address;
  useEffect(() => {
    if (!pcAddress || pcAddress !== choice.current) return;
    choice.current = undefined;
    memory.pictures.add(pcTab);
  }, [pcAddress, pcTab, memory]);

  // Before the panel is drawn: the picture it last showed is not seen first.
  useLayoutEffect(() => {
    const kept = memory.held;
    if (active) {
      // What the panel was opened for comes first.
      if (!kept?.resume || requestedBrowserAddress(sessionId)) return;
      kept.resume = false;
      latest.current.openIn(kept.tab, kept.url);
    } else if (controller.get().view !== 'picture') {
      if (kept) kept.resume = true;
      controller.leave({ handoff: null });
    }
  }, [active, controller, memory, sessionId]);
  // The panel opens on a tab with a page of the PC.
  const lastFrame = useRef(pictureFrame);
  lastFrame.current = pictureFrame;
  useLayoutEffect(() => {
    opening.current = active && controller.get().view === 'picture' ? { before: lastFrame.current } : null;
  }, [active, controller]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the panel's opening is a trigger; what opened is in a ref.
  useEffect(() => {
    if (!opening.current || opening.current.before === pictureFrame) return;
    // Whether pages are offered may be known only after the first picture.
    if (picture && pictureIsLocal && !offered) return;
    opening.current = null;
    if (picture && pictureIsLocal) latest.current.openIn(pcTab, pictureUrl);
    else if (picture) latest.current.seenOnPc();
  }, [active, picture, pictureFrame, pictureUrl, pictureIsLocal, offered, pcTab]);
  // Handed over for a sign-in: the person's part is on the PC's own page, which stays where it is.
  useEffect(() => {
    if (!handedOver || controller.get().view === 'picture') return;
    memory.held = null;
    controller.leave({ handoff: null });
  }, [handedOver, controller, memory]);

  // A page of the PC's browser is asked for: the one here is left for it, as for another tab.
  useEffect(
    () =>
      onHostPageRevealed((viewer) => {
        if (pagesOf(viewer) !== sessionId || controller.get().view === 'picture') return;
        opening.current = { before: lastFrame.current };
        controller.leave({ handoff: null });
      }),
    [controller, sessionId]
  );
  useEffect(
    () =>
      onWebPageReset(() => {
        choice.current = undefined;
        moving.current = null;
        count((times) => times + 1);
      }),
    []
  );

  /** The person sees this tab in the PC's browser from now on. */
  const toPicture = (): void => {
    const tab = held?.tab ?? OWN_TAB;
    if (tab !== OWN_TAB) memory.pictures.add(tab);
    choice.current = pcTabs.some(({ id }) => id === tab) ? undefined : view.address;
    controller.leave();
  };
  const toPage = (): void => {
    memory.pictures.delete(pcTab);
    openIn(pcTab, pictureUrl);
  };

  /** Leaves the page for another tab; it stays in the strip. */
  const setAside = (): void => {
    if (!picture) controller.leave({ handoff: null });
  };
  const selectTab = (id: string): void => {
    if (id === shownTab) return;
    setAside();
    const url = memory.held?.tab === id ? memory.held.url : (pcTabs.find((tab) => tab.id === id)?.url ?? '');
    if (openIn(id, url)) return;
    if (id !== OWN_TAB) {
      moving.current = null;
      selectPcTab(id);
      return;
    }
    memory.held = null;
    openOnPc(url, true);
  };
  /** Closes the page's tab; false when the PC has the tab to close. */
  const closeTab = (id: string): boolean => {
    if (memory.held?.tab !== id) return false;
    setAside();
    memory.held = null;
    redraw();
    return !pcTabs.some((tab) => tab.id === id);
  };

  const strip = (): DesktopBrowserTab[] => {
    if (!held) return pcTabs;
    const own: DesktopBrowserTab = {
      id: held.tab,
      title: held.title || new URL(held.url).host,
      url: held.url,
      active: !picture,
      loading: !picture && view.loading,
      kind: 'page',
    };
    const known = pcTabs.some((tab) => tab.id === held.tab);
    const tabs = pcTabs.map((tab) => {
      if (tab.id !== held.tab) return picture ? tab : { ...tab, active: false };
      return { ...tab, ...own, active: picture ? tab.active : true };
    });
    return known ? tabs : [...tabs, own];
  };

  return {
    open,
    openLink,
    selectTab,
    closeTab,
    setAside,
    seenOnPc,
    toPicture,
    toPage,
    stripTabs: strip(),
    /** The menu's way between the two: only where both can be. */
    switchable: phone && !handedOver && (!picture || offered),
  };
}
