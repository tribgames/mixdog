import {
  type FormEvent,
  type MouseEvent,
  type PointerEvent,
  type ReactNode,
  type WheelEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';

import type { VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import { visualizeCommentHints, visualizeCommentKind, visualizeElementName } from '../shared/visualize-comment-kinds';
import {
  postToPage,
  rectFromFractions,
  rectToFractions,
  spanRect,
  type VisualizeFeedbackRect,
} from '../shared/visualize-feedback';
import { showDesktopToast } from './desktop-toasts';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { touchPrimaryPointer } from './surface-input-focus';
import { Button } from './ui/primitives';
import { takeVisualizeElementPin, useVisualizeElementPinPending } from './visualize-elements-store';
import { useVisualizeCommentCardPlace, VisualizeCommentCard } from './visualize-comment-card';
import { type CommentDraft, commentDraftLabel, fullNotice, pinElement } from './visualize-comment-draft';
import { setActiveVisualizeKeyLayer, useVisualizeCommentKeys } from './visualize-comment-keys';
import {
  useVisualizePaneVideo,
  useVisualizePictureRelayout,
  VisualizeCommentMediaBar,
} from './visualize-comment-media';
import { keepCommentDraft, keptCommentDraft } from './visualize-page-memory';
import {
  fractionStyle,
  layerBox,
  liveRegion,
  paneFrame,
  paneVideo,
  regionUnder,
  showRegion,
} from './visualize-comment-pane';
import { useVisualizePickAnswers, type VisualizePickReason } from './visualize-comment-picks';
import {
  beginVisualizeCapture,
  createVisualizePickGate,
  takeVisualizeChoiceProposal,
  useVisualizeChoiceProposal,
  VISUALIZE_PROPOSAL_TTL_MS,
  visualizeProposalKey,
} from './visualize-feedback-gate';
import {
  peekVisualizePinOpen,
  removeVisualizePin,
  setVisualizeChoice,
  setVisualizePinImage,
  takeVisualizePinOpen,
  updateVisualizePinNote,
  useVisualizeFeedback,
  useVisualizePinOpenPending,
  visualizeAnchorSeen,
  visualizePaneFile,
  visualizePaneMarkers,
  visualizePinsFull,
  type VisualizeRegionTarget,
} from './visualize-feedback-store';
import { addCommentPin, cropWithMarksHidden, requestVisualizeMeasure } from './visualize-feedback-capture';
import './visualize-feedback.css';

export {
  captureVisualizeElementCrop,
  captureVisualizeRegionCrop,
  requestVisualizeDescription,
} from './visualize-feedback-capture';
export { useVisualizeFeedbackBridge } from './use-visualize-feedback-bridge';

/** A pointer that moves farther than this (CSS px) drags a region instead of clicking. */
const DRAG_PX = 5;
const NOTICE_MS = 2_500;
/** A video pin's region shows while the video is this close (s) to its time. */
const PIN_TIME_WINDOW_S = 0.5;

const VISUALIZE_COMMENT_HINT_SEEN_KEY = 'mixdog:visualize-comment-hint-seen';

/** What Comment mode accepts for these pane kinds, and the way out, as one line; no key is named on a touch screen. */
function visualizeCommentHintText(kinds: readonly string[]): string {
  const hints = visualizeCommentHints(kinds);
  if (touchPrimaryPointer()) {
    return hints
      .filter((hint) => !hint.keys)
      .map((hint) => t(hint.touchText ?? hint.text))
      .join(' · ');
  }
  const actions = hints.map((hint) => [hint.keys?.join(''), t(hint.text)].filter(Boolean).join(' '));
  return [...actions, `Esc ${t('End comments')}`].join(' · ');
}

/** The mode explains itself once (a toast, never a bar under the toolbar);
 *  after that the Comment button's pressed state is the only sign. Returns
 *  the toast's id. */
export function announceVisualizeCommentMode(kinds: readonly string[]): string | undefined {
  try {
    if (window.localStorage.getItem(VISUALIZE_COMMENT_HINT_SEEN_KEY)) return undefined;
    window.localStorage.setItem(VISUALIZE_COMMENT_HINT_SEEN_KEY, '1');
  } catch {
    // Storage unavailable: the hint shows each time.
  }
  return showDesktopToast(visualizeCommentHintText(kinds), 'info', { scope: 'visualize-comment' });
}

export { visualizeCardPlace } from './visualize-comment-card';

/** A notice the layer shows for a moment (a full pin queue). */
function useTransientNotice(): readonly [string, (notice: string) => void] {
  const [notice, setNotice] = useState('');
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => setNotice(''), NOTICE_MS);
    return () => clearTimeout(timer);
  }, [notice]);
  return [notice, setNotice];
}

/** The panel's own layer over a commentable pane in Comment mode. Panes
 *  that take elements (HTML): a trusted click asks the page (one-time id) to
 *  describe the element under it, the hover outline, Alt+↑/↓ and scrolling
 *  are forwarded. Panes that take regions: a drag marks one (on HTML, a drag
 *  past DRAG_PX is a region too). Video panes pause, show a timeline with
 *  their pins, and keep each pin's time. The note is typed into this layer's
 *  card, and only its submit makes (or changes) a pin. */
export function VisualizeCommentLayer({
  sessionId,
  tab,
  pane,
  index,
  comment,
  active = true,
}: {
  sessionId: string;
  tab: VisualizeTabView;
  pane: VisualizePaneView;
  index: number;
  comment: boolean;
  active?: boolean;
}) {
  const spec = visualizeCommentKind(pane.kind);
  const picks = spec?.select.includes('element') ?? false;
  const drags = spec?.select.includes('region') ?? false;
  const timed = spec?.anchors.includes('rect+time') ?? false;
  const paged = spec?.page ?? false;
  const media = spec?.media ?? false;
  const value = useVisualizeFeedback(sessionId);
  const { regions, next } = visualizePaneMarkers(value, tab.id, index);
  const layer = useRef<HTMLDivElement>(null);
  const start = useRef<{ x: number; y: number } | null>(null);
  /** The pointer moved past DRAG_PX: the click that follows is no pick. */
  const dragged = useRef(false);
  const pickReason = useRef<VisualizePickReason>('click');
  const card = useRef<HTMLFormElement>(null);
  const hoverFrame = useRef(0);
  const [pickGate] = useState(() => createVisualizePickGate());
  const [drag, setDrag] = useState<VisualizeFeedbackRect | null>(null);
  const [kept] = useState(() => keptCommentDraft(sessionId, tab.id, index));
  const [draft, setDraft] = useState<CommentDraft | null>(kept?.draft ?? null);
  const [note, setNote] = useState(kept?.note ?? '');
  // A comment with text outlives its page's frame (another tab or conversation shown meanwhile).
  useEffect(() => {
    keepCommentDraft(sessionId, tab.id, index, draft && note.trim() ? { draft, note } : null);
  }, [sessionId, tab.id, index, draft, note]);
  const commented = useRef(comment);
  const [capturing, setCapturing] = useState(false);
  const [hovered, setHovered] = useState<string | null>(null);
  /** The mounted layer (it renders only while it has something to show). */
  const [layerNode, setLayerNode] = useState<HTMLDivElement | null>(null);
  const attachLayer = useCallback((node: HTMLDivElement | null) => {
    layer.current = node;
    setLayerNode(node);
  }, []);
  const live = useRef({ value, draft, comment });
  live.current = { value, draft, comment };

  const cropsMedia = spec?.crop === 'image' || spec?.crop === 'video-frame';
  const placeRegion = (target: VisualizeRegionTarget): VisualizeFeedbackRect =>
    liveRegion(layer.current, cropsMedia, target) ?? target.view;
  const close = () => {
    setDraft(null);
    setNote('');
  };
  /** Ask the page to describe the element `selector` names; its answer is taken as `reason` says. */
  const describe = (target: HTMLIFrameElement, selector: string, reason: VisualizePickReason) => {
    pickReason.current = reason;
    postToPage(target, { type: 'describe', id: pickGate.request(performance.now()), selector });
  };
  /** Ask the page to describe another element for the open draft. */
  const retarget = (selector: string) => {
    const target = paneFrame(layer.current);
    if (target) describe(target, selector, 'retarget');
  };
  /** Alt+↑/↓: the draft's element widens or narrows, else the hover target does. */
  const step = (dir: 'up' | 'down') => {
    const target = paneFrame(layer.current);
    const open = live.current.draft;
    if (!target) return;
    if (open?.mode === 'new' && open.pick) {
      const node = dir === 'up' ? open.pick.path.at(-1) : open.pick.child;
      if (node) retarget(node.selector);
    } else if (!open) {
      postToPage(target, { type: 'hover-step', dir });
    }
  };
  const describePinOpen = () => {
    const pin = peekVisualizePinOpen(sessionId, tab.id, index);
    const selector = pin ? pinElement(pin) : null;
    const target = paneFrame(layer.current);
    if (!selector || !target) return;
    setDraft(null);
    describe(target, selector, 'open');
  };
  const keys = useRef({ step, close, describePinOpen });
  keys.current = { step, close, describePinOpen };

  useEffect(() => {
    const ended = commented.current && !comment;
    commented.current = comment;
    if (!ended) return;
    start.current = null;
    pickGate.cancel();
    setDrag(null);
    setDraft(null);
    setHovered(null);
  }, [comment, pickGate]);
  const [notice, setNotice] = useTransientNotice();
  useEffect(() => () => cancelAnimationFrame(hoverFrame.current), []);

  useVisualizePickAnswers({
    picks,
    pickGate,
    pickReason,
    sessionId,
    tabId: tab.id,
    index,
    layer,
    live,
    keys,
    setDraft,
    setNote,
    setNotice,
  });

  // A row of the Elements list asked for a pin on its element: ask the page to
  // describe it (the answer is accepted like a click's), once Comment mode is on.
  const elementPinPending = useVisualizeElementPinPending(tab.id, index);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the pending flag and Comment mode are the triggers; the rest is read when they fire
  useEffect(() => {
    if (!picks || !comment || !elementPinPending) return;
    const request = takeVisualizeElementPin(tab.id, index);
    const target = paneFrame(layer.current);
    if (!request || !target) return;
    if (draft && note.trim()) return;
    setDraft(null);
    describe(target, request.selector, 'click');
  }, [picks, comment, elementPinPending]);

  // A pin's composer card asked for that pin: reopen its comment card (a video
  // seeks to the pin's time; an element is described afresh, and the page's
  // answer reopens the pin like a click on it does).
  const pinOpenPending = useVisualizePinOpenPending(sessionId, tab.id, index);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the pending flag and Comment mode are the triggers; the rest is read when they fire
  useEffect(() => {
    if (!comment || !pinOpenPending) return;
    const pending = peekVisualizePinOpen(sessionId, tab.id, index);
    if (!pending) return;
    pickGate.cancel();
    if (pinElement(pending)) {
      describePinOpen();
      return;
    }
    const pin = takeVisualizePinOpen(sessionId, tab.id, index);
    if (pin?.target.type !== 'region') return;
    const seekTo = pin.target.time === undefined ? null : paneVideo(layer.current);
    if (seekTo && pin.target.time !== undefined) {
      seekTo.pause();
      seekTo.currentTime = pin.target.time;
    }
    const rect = placeRegion(pin.target);
    if (cropsMedia) showRegion(layer.current, rect);
    setDraft({ mode: 'edit', pinId: pin.id, rect });
    setNote(pin.note);
  }, [comment, pinOpenPending]);

  // The page outlines the element a comment is being written for.
  const editedPin = draft?.mode === 'edit' ? value.pins.find((pin) => pin.id === draft.pinId) : undefined;
  let selected: string | null = null;
  if (draft?.mode === 'new') selected = draft.pick?.selector ?? null;
  else if (editedPin?.target.type === 'element') selected = editedPin.target.selector;
  // An anchored region's box is the page's too: it outlines that one as selected.
  const selectedPin = editedPin?.target.type === 'region' && editedPin.target.anchor && paged ? editedPin.id : null;
  useEffect(() => {
    const target = paged ? paneFrame(layer.current) : null;
    if (target) postToPage(target, { type: 'select', selector: selected, pin: selectedPin });
  }, [paged, selected, selectedPin]);
  // A reopened pin that was sent or removed meanwhile closes its card.
  useEffect(() => {
    if (draft?.mode === 'edit' && !editedPin) close();
  });

  const { video, mediaState } = useVisualizePaneVideo(layer, comment, media);
  useVisualizePictureRelayout(layerNode, cropsMedia, video);
  useVisualizeCommentKeys(layer, { comment, picks, media }, live, keys);
  // A reopened pin on a picture stays beside it as the pane is laid out anew.
  useVisualizeCommentCardPlace(card, layer, draft?.rect ?? null, () =>
    draft?.mode === 'edit' && editedPin?.target.type === 'region'
      ? liveRegion(layer.current, cropsMedia, editedPin.target)
      : null
  );

  const confirmBar = paged ? (
    <VisualizeChoiceConfirm proposalKey={visualizeProposalKey(sessionId, tab.id, index)} active={active} />
  ) : null;
  // The page draws anchored regions itself (they follow its scroll and reflow).
  const drawnRegions = paged ? regions.filter(({ target }) => !target.anchor) : regions;
  if (!spec || (!comment && !capturing && (media || !drawnRegions.length))) return confirmBar;

  // Region pins on screen now (a video's only near its current time), and where.
  const shownRegions = drawnRegions
    .filter(
      ({ target }) =>
        !timed ||
        target.time === undefined ||
        !mediaState ||
        Math.abs(target.time - mediaState.time) < PIN_TIME_WINDOW_S
    )
    .map((region) => ({ ...region, rect: placeRegion(region.target) }));
  const regionAt = (clientX: number, clientY: number) => {
    const box = layerBox(layer.current);
    return box ? regionUnder(shownRegions, box, clientX, clientY) : undefined;
  };
  const hoverPage = (x: number, y: number) => {
    const target = paneFrame(layer.current);
    if (!target) return;
    const origin = target.getBoundingClientRect();
    postToPage(target, { type: 'hover', x: x < 0 ? -1 : x - origin.left, y: y < 0 ? -1 : y - origin.top });
  };

  const onClick = (event: MouseEvent<HTMLDivElement>) => {
    if (!comment || !event.nativeEvent.isTrusted || event.target !== event.currentTarget) return;
    if (dragged.current) {
      dragged.current = false;
      return;
    }
    if (draft) {
      if (note.trim()) return;
      close();
    }
    const hit = regionAt(event.clientX, event.clientY);
    if (hit) {
      setDraft({ mode: 'edit', pinId: hit.pin.id, rect: hit.rect });
      setNote(hit.pin.note);
      return;
    }
    const target = picks ? paneFrame(layer.current) : null;
    if (!target) return;
    const origin = target.getBoundingClientRect();
    pickReason.current = 'click';
    postToPage(target, {
      type: 'pick',
      id: pickGate.request(performance.now()),
      x: event.clientX - origin.left,
      y: event.clientY - origin.top,
    });
  };
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    setActiveVisualizeKeyLayer(event.currentTarget);
    if (!comment || !drags || event.button !== 0 || !event.nativeEvent.isTrusted) return;
    if (event.target !== event.currentTarget || (draft && note.trim())) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture?.(event.pointerId);
    start.current = { x: event.clientX, y: event.clientY };
    dragged.current = false;
    paneVideo(layer.current)?.pause();
  };
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    setActiveVisualizeKeyLayer(event.currentTarget);
    const from = start.current;
    const box = layerBox(layer.current);
    if (from) {
      const far = Math.max(Math.abs(event.clientX - from.x), Math.abs(event.clientY - from.y)) > DRAG_PX;
      if (!dragged.current && !far) return;
      if (!dragged.current && paged) hoverPage(-1, -1);
      dragged.current = true;
      if (box) setDrag(rectToFractions(spanRect(from, { x: event.clientX, y: event.clientY }), box));
      return;
    }
    if (!comment || draft) return;
    const hit = regionAt(event.clientX, event.clientY);
    setHovered(hit?.pin.id ?? null);
    if (!picks || hoverFrame.current) return;
    const { clientX, clientY } = event;
    hoverFrame.current = requestAnimationFrame(() => {
      hoverFrame.current = 0;
      if (hit) hoverPage(-1, -1);
      else hoverPage(clientX, clientY);
    });
  };
  const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    const from = start.current;
    start.current = null;
    setDrag(null);
    const box = layerBox(layer.current);
    if (!from || !dragged.current || !box || !event.nativeEvent.isTrusted) return;
    const area = spanRect(from, { x: event.clientX, y: event.clientY });
    if (area.width <= DRAG_PX || area.height <= DRAG_PX) return;
    if (visualizePinsFull(sessionId)) {
      setNotice(fullNotice());
      return;
    }
    const video = timed ? paneVideo(layer.current) : null;
    const opened: Extract<CommentDraft, { mode: 'new' }> = {
      mode: 'new',
      rect: rectToFractions(area, box),
      ...(video ? { time: Math.round(video.currentTime * 100) / 100 } : {}),
    };
    setDraft(opened);
    setNote('');
    // An HTML area counts the elements inside it, for its label, and names
    // the element it lies in, which its pin is drawn from.
    const target = paged ? paneFrame(layer.current) : null;
    if (!target) return;
    const origin = target.getBoundingClientRect();
    void requestVisualizeMeasure(target, { ...area, x: area.x - origin.left, y: area.y - origin.top }).then(
      (measured) => {
        if (!measured) return;
        const { anchor } = measured;
        const path = anchor?.path.map((node) => visualizeElementName(node, t)) ?? [];
        const pathPart = path.length ? { path } : {};
        const measuredDraft = {
          ...opened,
          elements: measured.count,
          ...(anchor
            ? { anchor: { selector: anchor.selector, rect: anchor.rect, ...pathPart, ...visualizeAnchorSeen(anchor) } }
            : {}),
        };
        setDraft((current) => (current === opened ? measuredDraft : current));
      }
    );
  };
  const onWheel = (event: WheelEvent<HTMLDivElement>) => {
    const target = paged && !draft ? paneFrame(layer.current) : null;
    if (!target) return;
    let scale = 1;
    if (event.deltaMode === 1) scale = 16;
    else if (event.deltaMode === 2) scale = 400;
    postToPage(target, { type: 'scroll', dx: event.deltaX * scale, dy: event.deltaY * scale });
  };

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    const text = note.trim();
    const current = draft;
    const box = layerBox(layer.current);
    if (!text || !current || !box) return;
    if (current.mode === 'edit') {
      updateVisualizePinNote(sessionId, current.pinId, text);
      close();
      return;
    }
    const base = {
      tabId: tab.id,
      tabLabel: tab.label,
      pane: index,
      paneKind: pane.kind,
      file: visualizePaneFile(pane),
      note: text,
      label: commentDraftLabel(current, editedPin, pane),
    };
    const frame = paneFrame(layer.current);
    const { added, crop } = addCommentPin(sessionId, base, current, {
      cropKind: spec.crop,
      layer: layer.current,
      frame,
      windowArea: rectFromFractions(current.rect, box),
    });
    close();
    if (!added) {
      setNotice(fullNotice());
      return;
    }
    // One capture at a time; a pin that cannot get a slot goes without a crop.
    if (!beginVisualizeCapture()) return;
    await cropWithMarksHidden(
      paged ? frame : null,
      crop,
      (image) => setVisualizePinImage(sessionId, added.id, image),
      setCapturing
    );
  };
  const remove = () => {
    if (draft?.mode === 'edit') removeVisualizePin(sessionId, draft.pinId);
    close();
  };

  const editing = draft?.mode === 'edit';
  const sizeOf = (rect: VisualizeFeedbackRect) => {
    const box = layerBox(layer.current);
    return box ? `${Math.round(rect.width * box.width)}×${Math.round(rect.height * box.height)}` : '';
  };
  let draftBox: ReactNode = null;
  if (draft?.mode === 'new') {
    draftBox = (
      <div
        className={`visualize-region-box ${draft.pick ? 'is-anchor' : 'is-selected'}`}
        style={fractionStyle(draft.rect)}
      >
        <span className="visualize-region-number">{next}</span>
      </div>
    );
  } else if (draft && editedPin?.target.type === 'element') {
    draftBox = <div className="visualize-region-box is-anchor" style={fractionStyle(draft.rect)} />;
  }
  return (
    <>
      {confirmBar}
      {/* biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: a pointer surface over the pane; keyboard users pin through the Elements list and move targets with Alt+↑/↓ */}
      <div
        ref={attachLayer}
        className={`visualize-region-layer${comment ? ' is-commenting' : ''}`}
        style={capturing ? { visibility: 'hidden' } : undefined}
        data-trusted-click=""
        onClick={onClick}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerLeave={() => {
          setHovered(null);
          if (picks && !draft) hoverPage(-1, -1);
        }}
        onPointerCancel={() => {
          start.current = null;
          setDrag(null);
        }}
        onWheel={onWheel}
      >
        {shownRegions.map(({ n, pin, rect }) => {
          const open = draft?.mode === 'edit' && draft.pinId === pin.id;
          const over = hovered === pin.id && !draft;
          let state = '';
          if (open) state = ' is-selected';
          else if (over) state = ' is-hover';
          return (
            <div key={pin.id} className={`visualize-region-box${state}`} style={fractionStyle(rect)}>
              <span className="visualize-region-number">{n}</span>
              {over ? (
                <span className="visualize-region-tag">
                  {pin.label}
                  <em>{sizeOf(rect)}</em>
                </span>
              ) : null}
            </div>
          );
        })}
        {drag && (
          <div className="visualize-region-box is-draft" style={fractionStyle(drag)}>
            <span className="visualize-region-tag">
              {t('Region')}
              <em>{sizeOf(drag)}</em>
            </span>
          </div>
        )}
        {notice && (
          <div className="visualize-region-notice" role="status">
            {notice}
          </div>
        )}
        {draft && (
          <>
            {draftBox}
            <VisualizeCommentCard
              cardRef={card}
              number={editing ? value.pins.findIndex((pin) => pin.id === draft.pinId) + 1 : next}
              label={commentDraftLabel(draft, editedPin, pane)}
              editing={editing}
              pick={draft.mode === 'new' ? draft.pick : undefined}
              note={note}
              setNote={setNote}
              submit={submit}
              remove={remove}
              close={close}
              retarget={retarget}
              active={active}
            />
          </>
        )}
        {video && mediaState ? (
          <VisualizeCommentMediaBar video={video} mediaState={mediaState} regions={regions} />
        ) : null}
      </div>
    </>
  );
}

/** A pane's confirm bar for a choice made without a gesture main could see.
 *  Only a trusted click or key press on its own button queues the choice;
 *  Cancel, a replacement or the timeout put the page's marks back. */
function VisualizeChoiceConfirm({ proposalKey, active = true }: { proposalKey: string; active?: boolean }) {
  const proposal = useVisualizeChoiceProposal(proposalKey);
  useEffect(() => {
    if (!proposal) return;
    const timer = setTimeout(() => {
      if (takeVisualizeChoiceProposal(proposalKey, proposal.id)) proposal.reset();
    }, VISUALIZE_PROPOSAL_TTL_MS);
    return () => clearTimeout(timer);
  }, [proposal, proposalKey]);
  const cancel = () => {
    if (proposal && takeVisualizeChoiceProposal(proposalKey, proposal.id)) proposal.reset();
  };
  useMobileBack(active && Boolean(proposal), cancel, 'modal');
  if (!proposal) return null;
  const label = proposal.choice.label || proposal.choice.choice;
  const confirm = (event: MouseEvent<HTMLButtonElement>) => {
    // A button's Enter/Space arrives as a click too; script-made ones do not count.
    if (!event.nativeEvent.isTrusted) return;
    if (!takeVisualizeChoiceProposal(proposalKey, proposal.id)) return;
    if (setVisualizeChoice(proposal.sessionId, proposal.choice, true)) proposal.queued();
    else proposal.reset();
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: a floating confirm bar, not a form fieldset
    <div className="visualize-choice-confirm" role="group" aria-label={t('Choose {{label}}?', { label })}>
      <span className="visualize-choice-confirm-text">{t('Choose {{label}}?', { label })}</span>
      <Button variant="primary" size="sm" data-trusted-click="" onClick={confirm}>
        {t('Choose')}
      </Button>
      <Button variant="quiet" size="sm" onClick={cancel}>
        {t('Cancel')}
      </Button>
    </div>
  );
}
