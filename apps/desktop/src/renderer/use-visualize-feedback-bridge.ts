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
import { consumeVisualizeChoiceGesture } from './visualize-feedback-gate';
import {
  forgetVisualizeSentPicks,
  setVisualizeChoice,
  useVisualizeFeedback,
  useVisualizePinOpenPending,
  visualizeFeedbackFor,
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
  tellMarks,
}: {
  session: string;
  shown: VisualizeTabView;
  pane: VisualizePaneView;
  index: number;
  frame: HTMLIFrameElement;
  message: Extract<VisualizeFeedbackPageMessage, { type: 'choice' }>;
  /** Has the page mark what is really picked. */
  tellMarks(): void;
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
  const target = { sessionId: session, tabId: shown.id, pane: index };
  void consumeVisualizeChoiceGesture(target, message.by, frame).then((meant) => {
    const settled = meant && setVisualizeChoice(session, choice, message.selected);
    // After every pick, taken or not: what was told for an earlier one may have reached the page after this one's mark.
    tellMarks();
    if (settled && message.selected && selector) queueChoiceThumbnail(session, choice, frame, selector);
  });
}

/** Wires the active tab's HTML panes to the feedback store: injects the page
 *  script on the desktop, answers page readiness, takes `data-choice` picks
 *  made with a real user gesture, mirrors Comment mode, the pin numbers and
 *  the picks into every page, and ends Comment mode on Esc. Pins come
 *  only from the Comment layer. */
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
  useVisualizeFeedback(sessionId);
  const live = useRef({ sessionId, tab, comment, setComment });
  live.current = { sessionId, tab, comment, setComment };

  // A pin's composer card was clicked: its card is reopened in Comment mode.
  const pinOpenPending = useVisualizePinOpenPending(sessionId, tab?.id ?? '');
  useEffect(() => {
    if (pinOpenPending && !live.current.comment) live.current.setComment(true);
  }, [pinOpenPending]);

  // Read from the store itself: a pick just settled is in it before this renders again.
  const stateFor = (index: number): VisualizeFeedbackParentMessage => {
    const current = live.current;
    const queued = visualizeFeedbackFor(current.sessionId);
    const tabId = current.tab?.id ?? '';
    return {
      type: 'state',
      comment: current.comment,
      markers: visualizePaneMarkers(queued, tabId, index).markers,
      choices: visualizePaneChoices(current.sessionId, tabId, index),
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
        forgetVisualizeSentPicks(session, shown.id, index);
        postToPage(frame, stateRef.current(index));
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
          tellMarks: () => postToPage(page, stateRef.current(index)),
        });
      }
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [body]);

  void tweaksRevision;
  const pageKey =
    body && tab
      ? JSON.stringify([
          tab.id,
          tab.revision,
          tab.panes.map((pane, index) =>
            visualizeCommentPage(pane.kind) ? [pane.kind, pane.url, stateFor(index), tweaksFor(index)] : null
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
      postToPage(frame, stateRef.current(index));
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
