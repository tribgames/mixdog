import { useEffect, useState } from 'react';

import { deferredModule } from '../deferred-module';
import { isSshConnectionWindow } from '../desktop-connection';
import { showDesktopToast } from '../desktop-toasts';
import { t } from '../i18n';
import { isMobileDeviceSurface } from '../mobile-surface';
import { markStatsAsked, readStatsSharing, statsAsked, useStatsSharing } from '../shared-stats';
import { ASK_SHARED_STATS_EVENT, openSharedStats } from '../shared-stats-window';
import { atNextConnection, noteShownOnce, useCoreHeard, useShownOnce } from '../shown-once';
import { starterGuideRetiredLocally, subscribeStarterGuideGone, useStarterGuideBlocking } from '../starter-guide-gate';
import { afterStartupReads } from '../startup-reads';
import { useStableEvent } from '../use-stable-event';
import { cardAsksPerson, useAtRest } from './at-rest';

const questionModule = deferredModule(() => import('../settings/stats-question'));

/** Whether to take part in the shared statistics, asked once by whichever client of the core comes first to it: as the
 *  starter guide goes away, once the start is over where none is under way, or in the place of an update's popup
 *  (use-release-news.tsx). Where the core has no server for them it never comes. Whoever opens the statistics without
 *  taking part gets it each time, in their place. */
export function useStatsQuestion({
  free,
  start,
  focusComposer,
}: {
  /** Nothing covers the window or is about to: a question that waited comes as soon as the person is at rest. */
  free: boolean;
  /** `plain`: no update came with it; `mended`: one whose news come in no popup. null: the popup leads to the question, or
   *  it is not known yet whether one comes. */
  start: 'plain' | 'mended' | null;
  focusComposer(): void;
}) {
  const [stage, setStage] = useState<'wanted' | 'open' | 'follows' | null>(null);
  const sharing = useStatsSharing();
  const { statsAsked: askedElsewhere } = useShownOnce();
  const heard = useCoreHeard();
  // The statistics are this PC's: the core of a server's window has others.
  const settled = () => askedElsewhere || statsAsked() || isSshConnectionWindow();
  // `prepare` reads the core last, so its answer also tells that the popup is at hand.
  const known = questionModule.peek() ? sharing : null;
  const due = Boolean(known?.offered && !known.joined && !settled());

  const prepare = useStableEvent(() => {
    if (settled()) return;
    questionModule.load().then(readStatsSharing, () => undefined);
  });
  const want = useStableEvent(() => {
    if (stage || settled()) return;
    if (!known) prepare();
    setStage('wanted');
  });
  /** Called as a popup closes. True when the question takes its place, at once; else it comes when it may. */
  const askInPlace = useStableEvent((): boolean => {
    const now = due && !cardAsksPerson();
    if (now) setStage('follows');
    else want();
    return now;
  });

  useEffect(() => {
    const ask = () =>
      questionModule.load().then(
        () => setStage('open'),
        () => undefined
      );
    window.addEventListener(ASK_SHARED_STATS_EVENT, ask);
    return () => window.removeEventListener(ASK_SHARED_STATS_EVENT, ask);
  }, []);

  const guideOpen = useStarterGuideBlocking();
  useEffect(() => (guideOpen ? afterStartupReads(prepare) : undefined), [guideOpen, prepare]);
  useEffect(() => subscribeStarterGuideGone(want), [want]);
  const [noGuide] = useState(() => isMobileDeviceSurface() || starterGuideRetiredLocally());
  const asksAtStart = heard && (start === 'mended' || (start === 'plain' && noGuide));
  useEffect(() => (asksAtStart ? afterStartupReads(want) : undefined), [asksAtStart, want]);

  const unread = stage === 'wanted' && !known;
  useEffect(() => (unread ? atNextConnection(prepare) : undefined), [unread, prepare]);
  const atRest = useAtRest(stage === 'wanted' && due && free && !guideOpen);
  useEffect(() => {
    if (stage !== 'wanted' || !known) return;
    if (!due) setStage(null);
    else if (atRest) setStage('open');
  }, [stage, known, due, atRest]);

  const shown = stage === 'open' || stage === 'follows';
  const leave = useStableEvent(() => {
    markStatsAsked();
    setStage(null);
    if (shown) focusComposer();
  });
  useEffect(() => {
    if (askedElsewhere) leave();
  }, [askedElsewhere, leave]);
  const later = useStableEvent(() => {
    noteShownOnce('statsAsked', true);
    leave();
  });
  const joined = useStableEvent(() => {
    leave();
    showDesktopToast(t('Thank you for joining.'), 'success');
    openSharedStats();
  });

  const Question = shown ? questionModule.peek()?.default : undefined;
  return {
    prepare,
    want,
    askInPlace,
    question: Question && <Question follows={stage === 'follows'} onJoined={joined} onClose={later} />,
  };
}
