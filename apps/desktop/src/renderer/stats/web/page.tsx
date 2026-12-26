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
import { type RoomEdges, StatsTools, useStatsContent } from '../stats-content';
import { MENU, type PageId } from '../stats-menu';
import { Published, publishedFigures, usePublishedFigures } from './published';
import './page.css';

/** Its rooms are as wide and as high as the page around them makes its own; page.css has the edges. */
const EDGES: RoomEdges = { beside: 80, wide: 1120, high: 872 };

interface Around {
  /** Where the choices go, at the end of the title's line. */
  tools: HTMLElement;
  /** Another page is opened from one of the pages. */
  onPage(page: PageId): void;
  /** The pages that have figures, whenever that changes. */
  onOffered(pages: PageId[]): void;
}

function Statistics({ page, tools, onPage, onOffered }: Around & { page: PageId }) {
  const phone = usePhoneSurfaceMarked();
  const stats = useStatsContent({ first: page, phone, useFigures: usePublishedFigures, edges: EDGES, onPage });
  // biome-ignore lint/correctness/useExhaustiveDependencies: only when it is chosen from outside
  useLayoutEffect(() => {
    if (page !== stats.page) stats.goTo(page);
  }, [page]);
  // Before the first report all of them stay in the menu, and each says so.
  const offered = MENU.flatMap(({ pages }) =>
    pages.filter((one) => stats.isCollecting || stats.isOffered(one)).map(({ id }) => id)
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: the same pages are no news
  useLayoutEffect(() => onOffered(offered), [offered.join()]);

  // The periods keep the end of the line; the rest has it before them, or a line of its own.
  const rest = stats.choices.filter((one) => one !== 'period');
  const ownLine = rest.length > (phone || stats.size === 'tight' ? 0 : 3);
  const choices = (
    <StatsTools line={ownLine}>
      {rest.map((one) => stats.choose(one, { width: phone ? (rest.length > 2 ? 72 : undefined) : 132 }))}
    </StatsTools>
  );
  return (
    <>
      {createPortal(
        <>
          {!ownLine && rest.length > 0 && choices}
          {stats.choose('period', { open: true })}
        </>,
        tools
      )}
      <div className="pubstats-window" data-fill={phone ? '' : undefined}>
        {ownLine && choices}
        {stats.room}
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

/** `room`: where the pages go; `narrow`: where the page around has no menu beside them. `ask` looks for the newest figures
 *  of what is in sight, and tells when they were read if the server is out of reach; `onWanted` is called when that is due
 *  at once. */
export function createStatistics({
  room,
  narrow,
  onWanted,
  ...around
}: Around & { room: HTMLElement; narrow: MediaQueryList; onWanted(): void }) {
  followDevice(narrow);
  const published = publishedFigures(onWanted);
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
