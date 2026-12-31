// The menu a selection inside a reply opens: quote the passage into the
// composer, or ask a side chat about it.
import { ArrowUp, MessageSquare, Quote } from 'lucide-react';
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { t } from './i18n';
import { useMessageUndo } from './message-undo';
import { useMobileBack } from './mobile-back';
import { usePhoneSurfaceMarked } from './mobile-surface';
import {
  addReplyQuote,
  focusQuotedComposer,
  quotedPassage,
  requestSideChat,
  selectionMenuPosition,
  useReplyQuotesFull,
} from './reply-quotes';
import { glideOffset } from './transcript-list-end-glide';

const REPLY_BODY = '.message.assistant .message-body';
const HIGHLIGHT = 'reply-quote';

type Picked = { text: string; range: Range };

/** The selection, when all of it lies inside one reply of this transcript. */
function pickedPassage(viewport: HTMLElement): Picked | null {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
  const range = selection.getRangeAt(0);
  const replyOf = (node: Node) => (node instanceof Element ? node : node.parentElement)?.closest(REPLY_BODY) ?? null;
  const reply = replyOf(range.startContainer);
  if (!reply || reply !== replyOf(range.endContainer) || !viewport.contains(reply)) return null;
  const text = quotedPassage(selection.toString());
  return text ? { text, range: range.cloneRange() } : null;
}

export function ReplySelectionMenu({
  viewport,
  sessionId,
  sideChat,
}: {
  viewport: RefObject<HTMLElement | null>;
  sessionId: string;
  /** Whether this conversation takes side chats (an agent chat does not). */
  sideChat: boolean;
}) {
  const phone = usePhoneSurfaceMarked();
  const [picked, setPicked] = useState<Picked | null>(null);
  const [asking, setAsking] = useState(false);
  const [question, setQuestion] = useState('');
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  const menu = useRef<HTMLDivElement>(null);
  const askingRef = useRef(asking);
  askingRef.current = asking;
  const quotesFull = useReplyQuotesFull(sessionId);
  const quotable = Boolean(useMessageUndo()?.quote);

  const close = useCallback(() => {
    setPicked(null);
    setAsking(false);
    setQuestion('');
  }, []);

  useEffect(() => {
    // A mouse drag is still choosing its range until the button comes up.
    let dragging = false;
    // A press on the menu itself: the selection it collapses must not take the menu away before the click lands.
    let onMenu = false;
    const read = () => {
      if (askingRef.current || dragging || onMenu) return;
      const node = viewport.current;
      setPicked(node ? pickedPassage(node) : null);
    };
    const down = (event: PointerEvent) => {
      onMenu = Boolean(menu.current?.contains(event.target as Node));
      if (onMenu) return;
      if (askingRef.current) return close();
      dragging = event.pointerType === 'mouse';
      if (dragging) setPicked(null);
    };
    const up = () => {
      if (!dragging) return;
      dragging = false;
      read();
    };
    const clicked = () => {
      onMenu = false;
    };
    document.addEventListener('selectionchange', read);
    document.addEventListener('pointerdown', down, true);
    document.addEventListener('pointerup', up, true);
    document.addEventListener('pointercancel', up, true);
    document.addEventListener('click', clicked, true);
    return () => {
      document.removeEventListener('click', clicked, true);
      document.removeEventListener('selectionchange', read);
      document.removeEventListener('pointerdown', down, true);
      document.removeEventListener('pointerup', up, true);
      document.removeEventListener('pointercancel', up, true);
    };
  }, [viewport, close]);

  useLayoutEffect(() => {
    const scroller = viewport.current;
    if (!picked || !scroller) return setPlace(null);
    const update = () => {
      const node = menu.current;
      if (!node) return;
      const visual = window.visualViewport;
      const view = {
        width: visual?.width ?? window.innerWidth,
        height: visual?.height ?? window.innerHeight,
      };
      const size = { width: node.offsetWidth, height: node.offsetHeight };
      const frame = scroller.getBoundingClientRect();
      // Rows still gliding to their places come to rest without a scroll that would tell of it.
      const lower = glideOffset(picked.range.startContainer);
      const drawn = [...picked.range.getClientRects()];
      const rects = (
        lower === 0 ? drawn : drawn.map(({ x, y, width, height }) => new DOMRect(x, y - lower, width, height))
      ).filter((rect) => rect.width > 0 && rect.bottom > frame.top && rect.top < Math.min(frame.bottom, view.height));
      // The phone's keyboard may cover the passage while its question is typed: the field then rests on the keyboard.
      if (!rects.length && asking) {
        return setPlace({ left: Math.max(8, (view.width - size.width) / 2), top: view.height - size.height - 8 });
      }
      setPlace(rects.length ? selectionMenuPosition(rects, size, view, phone) : null);
    };
    update();
    scroller.addEventListener('scroll', update, { passive: true });
    window.addEventListener('resize', update);
    window.visualViewport?.addEventListener('resize', update);
    return () => {
      scroller.removeEventListener('scroll', update);
      window.removeEventListener('resize', update);
      window.visualViewport?.removeEventListener('resize', update);
    };
  }, [picked, asking, phone, viewport]);

  // Typing the question moves the selection into the field; the passage stays marked meanwhile.
  useEffect(() => {
    // Safari before 17.2 has no highlight registry: the passage is then unmarked while its question is typed.
    const highlights = globalThis.CSS?.highlights;
    if (!asking || !picked || !highlights) return;
    highlights.set(HIGHLIGHT, new Highlight(picked.range));
    return () => void highlights.delete(HIGHLIGHT);
  }, [asking, picked]);

  const open = picked !== null;
  useMobileBack(asking, close);
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return;
      // Capture phase: the composer's own Esc would interrupt the running turn.
      event.preventDefault();
      event.stopPropagation();
      window.getSelection()?.removeAllRanges();
      close();
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [open, close]);

  if (!picked) return null;
  const quote = () => {
    if (!addReplyQuote(sessionId, picked.text)) return;
    window.getSelection()?.removeAllRanges();
    close();
    focusQuotedComposer(sessionId);
  };
  const ask = () => {
    const text = question.trim();
    if (!text) return;
    requestSideChat({ sessionId, question: text, quote: picked.text });
    close();
  };
  return createPortal(
    <div
      ref={menu}
      className="reply-selection-menu"
      role="toolbar"
      aria-label={t('Selected text')}
      style={place ? { left: place.left, top: place.top } : { visibility: 'hidden' }}
      onMouseDown={(event) => {
        if (!(event.target instanceof HTMLInputElement)) event.preventDefault();
      }}
    >
      {asking ? (
        <form
          className="reply-selection-ask"
          onSubmit={(event) => {
            event.preventDefault();
            ask();
          }}
        >
          <input
            type="text"
            // biome-ignore lint/a11y/noAutofocus: the field opens on the user's own press of "Side chat"
            autoFocus
            value={question}
            aria-label={t('Ask about this')}
            placeholder={t('Ask about this')}
            onChange={(event) => setQuestion(event.target.value)}
          />
          <button type="submit" className="reply-selection-send" aria-label={t('Send')} disabled={!question.trim()}>
            <ArrowUp size={14} aria-hidden="true" />
          </button>
        </form>
      ) : (
        <>
          <button type="button" disabled={quotesFull || !quotable} onClick={quote}>
            <Quote size={14} aria-hidden="true" />
            {t('Quote')}
          </button>
          {sideChat && (
            <button type="button" onClick={() => setAsking(true)}>
              <MessageSquare size={14} aria-hidden="true" />
              {t('Side chat')}
            </button>
          )}
        </>
      )}
    </div>,
    document.body
  );
}
