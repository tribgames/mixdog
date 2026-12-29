// The statistics as pages of a web page around them (the operator's, in the repository of the statistics server), built by
// scripts/build-stats-page.mjs. That page has the menu, the titles, the address and the clock; here are the pages
// themselves and what is chosen on them.
import './words';
import '../../bootstrap-styles';
import 'pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css';

import { useLayoutEffect } from 'react';
import { createPortal, flushSync } from 'react-dom';
import { createRoot, type Root } from 'react-dom/client';

import { installFocusModality } from '../../focus-modality';
import { usePhoneSurfaceMarked } from '../../mobile-surface';
import { TooltipLayer } from '../../TooltipLayer';
import { type RoomEdges, useStatsContent } from '../stats-content';
import { type PageId, PAGES } from '../stats-menu';
import { EmptyMarkContext } from '../stats-parts';
import { Published, publishedFigures, usePublishedFigures } from './published';
import './page.css';

/** Its rooms are as wide and as high as the page around them makes its own; page.css has the edges. */
const EDGES: RoomEdges = { beside: 80, besidePhone: 24, small: 360, wide: 1120, high: 872 };

interface Around {
  /** Where the choices go, at the end of the title's line. */
  tools: HTMLElement;
  /** Another page is opened from one of the pages. */
  onPage(page: PageId): void;
}

function Statistics({ page, tools, onPage }: Around & { page: PageId }) {
  const phone = usePhoneSurfaceMarked();
  const stats = useStatsContent({
    first: page,
    phone,
    useFigures: usePublishedFigures,
    edges: EDGES,
    onPage,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: only when it is chosen from outside
  useLayoutEffect(() => {
    if (page !== stats.page) stats.goTo(page);
  }, [page]);

  const { icon: Icon } = PAGES[stats.page];
  return (
    <>
      {createPortal(stats.head, tools)}
      <div className="pubstats-window" data-fill={phone ? '' : undefined}>
        {stats.below}
        <EmptyMarkContext.Provider value={<Icon size={28} strokeWidth={1.25} aria-hidden="true" />}>
          {stats.room}
        </EmptyMarkContext.Provider>
      </div>
      <TooltipLayer />
    </>
  );
}

/** The marks the app's styles go by, kept as the device has it. */
function followDevice(narrow: MediaQueryList) {
  const root = document.documentElement;
  const light = window.matchMedia('(prefers-color-scheme: light)');
  const mark = () => {
    root.dataset.mixdogTheme = light.matches ? 'light' : 'dark';
    root.toggleAttribute('data-mixdog-mobile-tabs', narrow.matches);
  };
  mark();
  for (const query of [narrow, light]) query.addEventListener('change', mark);
  installFocusModality();
}

/** `room`: where the pages go; `narrow`: where the page around leaves them a phone's room. `ask` looks for the newest figures
 *  of what is in sight, and tells when they were read if the server is out of reach; `onWanted` is called when that is due
 *  at once: other figures are wanted, the page comes back out of the browser's memory, or the connection does. */
export function createStatistics({
  room,
  narrow,
  onWanted,
  ...around
}: Around & { room: HTMLElement; narrow: MediaQueryList; onWanted(): void }) {
  followDevice(narrow);
  const published = publishedFigures(onWanted);
  for (const event of ['pageshow', 'online']) window.addEventListener(event, onWanted);
  let root: Root | null = null;
  return {
    show(page: PageId) {
      root ??= createRoot(room);
      const open = root;
      flushSync(() =>
        open.render(
          <Published.Provider value={published}>
            <Statistics page={page} {...around} />
          </Published.Provider>
        )
      );
    },
    hide() {
      root?.unmount();
      root = null;
    },
    ask: published.ask,
  };
}
