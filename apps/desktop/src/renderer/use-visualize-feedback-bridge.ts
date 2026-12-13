import { useEffect, useRef } from 'react';
import type { VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import { visualizeCommentPage, visualizeElementNouns } from '../shared/visualize-comment-kinds';
import {
  postToPage,
  type VisualizeFeedbackPageMessage,
  type VisualizeFeedbackParentMessage,
  visualizeFeedbackPageMessage,
} from '../shared/visualize-feedback';
import { tweakOps } from '../shared/visualize-tweaks';
import { t } from './i18n';
import { queueChoiceThumbnail } from './visualize-feedback-capture';
import { consumeVisualizeChoiceGesture, proposeVisualizeChoice, visualizeProposalKey } from './visualize-feedback-gate';
import {
  setVisualizeChoice,
  useVisualizeFeedback,
  useVisualizePinOpenPending,
  visualizePaneChoices,
  visualizePaneFile,
  visualizePaneMarkers,
} from './visualize-feedback-store';
import { openVisualizePageLink } from './visualize-store';
import {
  setVisualizeTweakDefs,
  useVisualizeTweaksRevision,
  visualizePaneTweaks,
  visualizeTweakValues,
  visualizeTweakVersion,
} from './visualize-tweaks-store';

const READY_ANSWER_MS = 200;

function settlePageChoice({
  session,
  shown,
  pane,
  index,
  frame,
  message,
  commenting,
  reset,
}: {
  session: string;
  shown: VisualizeTabView;
  pane: VisualizePaneView;
  index: number;
  frame: HTMLIFrameElement;
  message: Extract<VisualizeFeedbackPageMessage, { type: 'choice' }>;
  commenting(): boolean;
  reset(): void;
}): void {
  const choice = {
    tabId: shown.id,
    tabLabel: shown.label,
    pane: index,
    file: visualizePaneFile(pane),
    group: message.group,
    choice: message.choice,
    label: message.label,
  };
  const { selector } = message;
  const queued = () => {
    if (selector) queueChoiceThumbnail(session, choice, frame, selector);
  };
  void consumeVisualizeChoiceGesture({ sessionId: session, tabId: shown.id, pane: index }).then((spent) => {
    if (spent) {
      if (!setVisualizeChoice(session, choice, message.selected)) reset();
      else if (message.selected) queued();
      return;
    }
    // An unpick without a gesture leaves the queue as it is (the chip clears it).
    const proposed =
      message.selected &&
      !commenting() &&
      proposeVisualizeChoice(
        visualizeProposalKey(session, shown.id, index),
        { sessionId: session, choice, reset, queued },
        performance.now()
      );
    if (!proposed) reset();
  });
}

/** Wires the active tab's HTML panes to the feedback store: injects the page
 *  script on the desktop, answers page readiness, takes `data-choice` picks
 *  made with a real user gesture, mirrors Comment mode and the pin numbers
 *  into every page, and ends Comment mode on Esc. Pins come only from the
 *  Comment layer. */
export function useVisualizeFeedbackBridge({
  sessionId,
  tab,
  body,
  comment,
  setComment,
}: {
  sessionId: string;
  tab: VisualizeTabView | null;
  body: HTMLElement | null;
  comment: boolean;
  setComment(on: boolean): void;
}): void {
  const value = useVisualizeFeedback(sessionId);
  const live = useRef({ sessionId, tab, comment, value, setComment });
  live.current = { sessionId, tab, comment, value, setComment };

  // A pin's composer card was clicked: its card is reopened in Comment mode.
  const pinOpenPending = useVisualizePinOpenPending(sessionId, tab?.id ?? '');
  useEffect(() => {
    if (pinOpenPending && !live.current.comment) live.current.setComment(true);
  }, [pinOpenPending]);

  const stateFor = (index: number, withChoices: boolean): VisualizeFeedbackParentMessage => {
    const current = live.current;
    const tabId = current.tab?.id ?? '';
    return {
      type: 'state',
      comment: current.comment,
      markers: visualizePaneMarkers(current.value, tabId, index).markers,
      ...(withChoices ? { choices: visualizePaneChoices(current.value, tabId, index) } : {}),
      nouns: visualizeElementNouns(t),
    };
  };
  const stateRef = useRef(stateFor);
  stateRef.current = stateFor;

  // The overrides the user set on a pane's declared tweaks (null: it has none).
  const tweaksFor = (index: number): VisualizeFeedbackParentMessage | null => {
    const { sessionId: session, tab: shown } = live.current;
    const pane = shown?.panes[index];
    if (!shown || !pane) return null;
    const tweaks = visualizePaneTweaks(session, shown.id, index);
    if (!tweaks.length) return null;
    return {
      type: 'tweaks',
      ops: tweakOps(tweaks, visualizeTweakValues(session, shown.id, index, visualizeTweakVersion(shown, pane))),
    };
  };
  const tweaksRef = useRef(tweaksFor);
  tweaksRef.current = tweaksFor;
  const tweaksRevision = useVisualizeTweaksRevision();

  // Page → panel.
  useEffect(() => {
    if (!body) return;
    const answered = new WeakMap<object, number>();
    const onMessage = (event: MessageEvent) => {
      const message = visualizeFeedbackPageMessage(event.data);
      if (!message || !event.source) return;
      const { sessionId: session, tab: shown } = live.current;
      if (!shown) return;
      let frame: HTMLIFrameElement | null = null;
      let index = -1;
      for (const cell of body.querySelectorAll<HTMLElement>('[data-visualize-pane]')) {
        const candidate = cell.querySelector('iframe');
        if (candidate?.contentWindow && candidate.contentWindow === event.source) {
          frame = candidate;
          index = Number(cell.dataset.visualizePane);
          break;
        }
      }
      const pane = shown.panes[index];
      if (!frame || !pane || !visualizeCommentPage(pane.kind)) return;
      const now = performance.now();
      if (message.type === 'ready') {
        if (now - (answered.get(event.source) ?? Number.NEGATIVE_INFINITY) < READY_ANSWER_MS) return;
        answered.set(event.source, now);
        postToPage(frame, stateRef.current(index, true));
      } else if (message.type === 'tweaks') {
        const defs = setVisualizeTweakDefs(session, shown.id, index, message.raw);
        const replay = tweaksRef.current(index);
        if (replay) postToPage(frame, replay);
        if (defs && 'error' in defs) postToPage(frame, { type: 'tweaks-problem', reason: defs.error });
      } else if (message.type === 'exit-comment') {
        if (live.current.comment) live.current.setComment(false);
      } else if (message.type === 'link') {
        if (!live.current.comment) openVisualizePageLink(session, message.url, message.external);
      } else if (message.type === 'choice') {
        // Comment mode covers the pane: no page click can be a choice then.
        if (live.current.comment) return;
        const page = frame;
        settlePageChoice({
          session,
          shown,
          pane,
          index,
          frame: page,
          message,
          commenting: () => live.current.comment,
          reset: () => postToPage(page, stateRef.current(index, true)),
        });
      }
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [body]);

  // Desktop: main runs the page script in each loaded HTML pane (a remote
  // client inlines it into the pane's document instead).
  useEffect(() => {
    const attach = window.mixdogDesktop?.visualizeFeedbackAttach;
    if (!body || !attach) return;
    const onLoad = (event: Event) => {
      const frame = event.target;
      if (!(frame instanceof HTMLIFrameElement)) return;
      const cell = frame.closest<HTMLElement>('[data-visualize-pane]');
      const { sessionId: session, tab: shown } = live.current;
      const pane = cell && shown ? shown.panes[Number(cell.dataset.visualizePane)] : undefined;
      if (!shown || !pane || !visualizeCommentPage(pane.kind)) return;
      void attach(session, shown.id).catch(() => {});
    };
    body.addEventListener('load', onLoad, true);
    return () => body.removeEventListener('load', onLoad, true);
  }, [body]);

  void tweaksRevision;
  const pageKey =
    body && tab
      ? JSON.stringify([
          tab.id,
          tab.revision,
          tab.panes.map((pane, index) =>
            visualizeCommentPage(pane.kind) ? [pane.kind, pane.url, stateFor(index, false), tweaksFor(index)] : null
          ),
        ])
      : '';
  // biome-ignore lint/correctness/useExhaustiveDependencies: pageKey is the re-send trigger; the messages are read through the live refs
  useEffect(() => {
    const shown = live.current.tab;
    if (!body || !shown) return;
    shown.panes.forEach((pane, index) => {
      if (!visualizeCommentPage(pane.kind)) return;
      const frame = body.querySelector<HTMLIFrameElement>(`[data-visualize-pane="${index}"] iframe`);
      if (!frame) return;
      postToPage(frame, stateRef.current(index, false));
      const tweaks = tweaksRef.current(index);
      if (tweaks) postToPage(frame, tweaks);
    });
  }, [body, pageKey]);

  // Esc leaves Comment mode (inside a page, the page script reports it).
  useEffect(() => {
    if (!comment) return;
    const section = body?.closest('.visualize-pane');
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      const target = event.target as Node | null;
      if (target !== document.body && !(target && section?.contains(target))) return;
      live.current.setComment(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [body, comment]);
}
