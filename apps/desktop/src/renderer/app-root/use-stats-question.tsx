import { useEffect, useState } from 'react';

import { deferredModule } from '../deferred-module';
import { showDesktopToast } from '../desktop-toasts';
import { t } from '../i18n';
import { markStatsAsked, readStatsSharing, statsAsked, useStatsSharing } from '../shared-stats';
import { openSharedStats } from '../shared-stats-window';
import { subscribeStarterGuideGone, useStarterGuideBlocking } from '../starter-guide-gate';
import { afterStartupReads } from '../startup-reads';
import { useStableEvent } from '../use-stable-event';

const questionModule = deferredModule(() => import('../settings/stats-question'));

/** Whether to take part in the shared statistics, asked once on this device: as the starter guide goes away, or in the
 *  place of an update's popup (use-release-news.tsx). Where the core has no server for them it never comes. */
export function useStatsQuestion({
  free,
  focusComposer,
}: {
  /** Nothing covers the window or is about to: a question that waited comes now. */
  free: boolean;
  focusComposer(): void;
}) {
  const [stage, setStage] = useState<'wanted' | 'open' | 'follows' | null>(null);
  const sharing = useStatsSharing();
  // `prepare` reads the core last, so its answer also tells that the popup is at hand.
  const known = questionModule.peek() ? sharing : null;
  const due = Boolean(known?.offered && !known.joined && !statsAsked());

  const prepare = useStableEvent(() => {
    if (statsAsked()) return;
    questionModule.load().then(readStatsSharing, () => undefined);
  });
  const want = useStableEvent(() => {
    if (stage || statsAsked()) return;
    if (!known) prepare();
    setStage('wanted');
  });
  /** Called as a popup closes. True when the question takes its place, at once; else it comes when it may. */
  const askInPlace = useStableEvent((): boolean => {
    if (due) setStage('follows');
    else want();
    return due;
  });

  const guideOpen = useStarterGuideBlocking();
  useEffect(() => (guideOpen ? afterStartupReads(prepare) : undefined), [guideOpen, prepare]);
  useEffect(() => subscribeStarterGuideGone(want), [want]);

  useEffect(() => {
    if (stage !== 'wanted' || !known) return;
    if (!due) setStage(null);
    else if (free) setStage('open');
  }, [stage, known, due, free]);

  const close = useStableEvent(() => {
    markStatsAsked();
    setStage(null);
    focusComposer();
  });
  const joined = useStableEvent(() => {
    close();
    showDesktopToast(t('Thank you for joining.'), 'success');
    openSharedStats();
  });

  const Question = stage === 'open' || stage === 'follows' ? questionModule.peek()?.default : undefined;
  return {
    prepare,
    askInPlace,
    question: Question && <Question follows={stage === 'follows'} onJoined={joined} onClose={close} />,
  };
}
