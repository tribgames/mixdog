import { ChevronDown, ExternalLink, X } from 'lucide-react';
import {
  Children,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  createContext,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { OPEN_TASK_SESSION_EVENT } from './agent-task-events';
import {
  type ApprovalHold,
  keysOpen,
  lastDecisionAt,
  noteApprovalDecision,
  settleLeft,
  useApprovalHold,
  watchApprovalKeys,
} from './approval-focus';
import {
  MAX_FAVICON_URL_CHARS,
  type ApprovalPageBox,
  type ApprovalPageSnapshotData,
  parseApprovalPageSnapshot,
  safeApprovalImageUrl,
} from './approval-prompt-media';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { formatCompactElapsed, formatElapsedOrZero } from './text-format';
import { ImageLightbox, type LightboxItem } from './image-lightbox';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { type OwnWords, OwnWordsField } from './own-words';
import { bindCardKeys, isTypingTarget } from './question-card-keys';
import { useSurfaceActive, useSurfaceInteractive } from './surface-activity';

/** Opens a sub-agent's session from the card ("세션 열기"); provided by the dock. */
export const ApprovalOpenSessionContext = createContext<((sessionId: string) => void) | null>(null);

export interface ApprovalButton {
  label: string;
  /** primary: the blue allow. */
  tone?: 'primary';
  /** The refusal: Esc's button, and the one that stays beside "Send" once the person writes. */
  deny?: boolean;
  disabled?: boolean;
  /** "Always allow": never the initial focus and never the card's own Enter;
   *  pressed only by a click, or Enter / Space on it once focused on purpose. */
  always?: boolean;
  /** Its tooltip and accessible description (what "Always allow" changes,
   *  why a click is required); the label otherwise. */
  hint?: string;
  onClick?: () => void;
}

/** A URL as the card's address: site and path only, no scheme, query, fragment, or trailing slash. */
export function addressOf(url: string): string {
  const trimmed = url.trim();
  if (!trimmed) return '';
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
      const path = parsed.pathname === '/' ? '' : parsed.pathname.replace(/\/$/, '');
      return `${parsed.host}${path}`;
    }
  } catch {
    // Non-URL or schemeless addresses fall through to string cleanup below.
  }
  return trimmed
    .replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
    .replace(/[?#].*$/, '')
    .replace(/\/$/, '');
}

/** The longest address a sentence takes whole. */
const SENTENCE_ADDRESS = 44;

/** An address inside a sentence: a long one loses its middle, never any of its host. */
export function shortAddress(address: string): string {
  const [host] = address.split('/', 1);
  if (address.length <= SENTENCE_ADDRESS || address === host) return address;
  const room = SENTENCE_ADDRESS - host.length - 2;
  return `${host}/…${room > 0 ? address.slice(-room) : ''}`;
}

export { type ApprovalPageBox, type ApprovalPageSnapshotData, parseApprovalPageSnapshot, safeApprovalImageUrl };
/** A picture on the card. A press opens what it shows (`onOpen`), or enlarges it in the image lightbox. */
export function ApprovalPicture({
  src,
  alt = '',
  label,
  name,
  highlight,
  onOpen,
}: {
  src: string;
  alt?: string;
  label: string;
  /** What the lightbox calls it. */
  name: string;
  /** The part the request is about, in fractions of the picture. */
  highlight?: LightboxItem['highlight'];
  onOpen?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const at = (part: number) => `${part * 100}%`;
  return (
    <>
      <button
        type="button"
        className="approval-page-snapshot"
        data-opens={onOpen ? '' : undefined}
        aria-label={label}
        data-tooltip={label}
        onClick={(event) => {
          event.stopPropagation();
          if (onOpen) onOpen();
          else setOpen(true);
        }}
      >
        <img src={src || undefined} alt={alt} />
        {highlight && (
          <span
            className="approval-target-box"
            aria-hidden="true"
            style={{
              left: at(highlight.left),
              top: at(highlight.top),
              width: at(highlight.width),
              height: at(highlight.height),
            }}
          />
        )}
        {onOpen && (
          <span className="approval-picture-open" aria-hidden="true">
            <ExternalLink />
          </span>
        )}
      </button>
      {open && (
        <ImageLightbox
          items={[{ id: 'approval-snapshot', src, name, highlight }]}
          startId="approval-snapshot"
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

/** The page as it was asked about, its target boxed. */
export function ApprovalPageSnapshot({
  snapshot,
  label,
  onOpen,
}: {
  snapshot: ApprovalPageSnapshotData;
  label?: string;
  /** Shows the page itself; without it the picture is enlarged. */
  onOpen?: () => void;
}) {
  const { targetBox: box, width, height } = snapshot;
  return (
    <ApprovalPicture
      src={snapshot.dataUrl}
      onOpen={onOpen}
      label={onOpen ? t('Open page') : t('Open image')}
      name={label?.trim() || t('Open image')}
      highlight={
        box && {
          left: box.x / width,
          top: box.y / height,
          width: box.width / width,
          height: box.height / height,
          aspectRatio: width / height,
        }
      }
    />
  );
}

export interface ApprovalPromptProps {
  /** The question ("이 메일을 보낼까요?"). */
  title: string;
  /** The page's favicon before the title; `icon` stands in without one. */
  favicon?: string;
  icon?: ReactNode;
  /** The app or service it reaches, at the head's right end. */
  service?: string;
  /** The raw name behind it, as a tooltip. */
  tooltip?: string;
  /** Said politely to a screen reader when it changes ('' says nothing). */
  announce?: string;
  /** The id of the words in the body that say what is asked, read out with the title as the card takes the focus. */
  describedBy?: string;
  /** Another agent asking in this conversation ("Lead › Reviewer"); the conversation's own goes unnamed. */
  requester?: string;
  /** The session whose request this is, when it is another one's: one this chat handed work to, or a hand-over's. */
  target?: { name: string } | null;
  /** A sub-agent's own session: the "세션 열기" link. `handoff`: a session
   *  this chat handed work to, opened as any session is (not as a sub-agent). */
  sessionLink?: { sessionId: string; label: string; handoff?: boolean } | null;
  /** The card can be closed unanswered: ✕ at the head's end, and Esc. */
  onClose?: () => void;
  /** "1/2" when more requests wait (the dock: "1/N" for another session's too). */
  queue?: string;
  /** The timer's end ("0:28 남음"), or a fixed corner text. */
  expiresAt?: number;
  /** When the request lapses: "15분 안에" (in place of the queue). */
  deadline?: number;
  corner?: string;
  /** Left to right, the primary last. */
  buttons: ApprovalButton[];
  /** Which button takes focus: the allow, or deny for anything risky. `card`: none; only its own fields and buttons
   *  answer Enter. */
  focus: 'deny' | 'primary' | 'card';
  /** Enter allows (the primary); false for payment, delete, an Office rollback or
   *  recovery discard (shared/approval-enter-rule.ts) and unconfirmed targets. */
  enterAllows: boolean;
  /** The person's own words (own-words.tsx) and where they go: written, "Send" stands in the place of every answer but
   *  the refusal. The card draws their field itself (`ApprovalOwnWords`). */
  own?: OwnWords;
  onSend?: (words: string) => void;
  /** Replaces the buttons: how it ended ("Allowed from Pixel"). */
  status?: string;
  error?: ScreenNotice;
  busy?: boolean;
  kind?: string;
  agentMode?: boolean;
  data?: Record<`data-${string}`, string | undefined>;
  /** The body: what the request is about and the exact words of it. */
  children?: ReactNode;
}

export const clock = (ms: number) => formatCompactElapsed(Math.ceil(ms / 1000) * 1000);

/** "15분 안에": the time a request has left, in whole minutes (seconds in the last one). */
export function deadlineText(ms: number): string {
  const seconds = Math.max(0, Math.ceil(ms / 1000));
  const shown = seconds < 60 ? seconds : Math.ceil(seconds / 60) * 60;
  return t('Within {{time}}', { time: formatElapsedOrZero(shown * 1000) });
}

function useNow(enabled: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  // An off-screen card does not tick; shown again, it catches up at once.
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    if (!enabled || !surfaceActive) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(timer);
  }, [enabled, surfaceActive]);
  return now;
}

interface ApprovalLiveState {
  press(button: ApprovalButton): void;
  /** Esc: closes the card, or refuses. In one of its fields it first leaves the field. */
  leave: ApprovalButton | undefined;
  /** Enter where nothing of its own has the focus. */
  enterAnswer: ApprovalButton | undefined;
  /** Enter in a field that takes a value. */
  fieldAnswer: ApprovalButton | undefined;
  fieldKeys: boolean;
}

const OwnWordsContext = createContext<{ own: OwnWords; send(): void; busy: boolean } | null>(null);

const PressGuardContext = createContext<{ down(): void; early: { current: boolean } } | null>(null);

/** The press of what stands in the card's text: one that began while the card settles is meant for the card before it. */
function useGuardedPress(onPress: (() => void) | undefined) {
  const guard = useContext(PressGuardContext);
  return {
    onPointerDown: guard?.down,
    onClick: (event: MouseEvent) => {
      if (!(guard?.early.current && event.detail > 0)) onPress?.();
    },
  };
}

/** The box for the person's own words (own-words.tsx), where the card wants it: last, or beside the page's picture. */
export function ApprovalOwnWords({ besideValue }: { besideValue?: boolean }) {
  const card = useContext(OwnWordsContext);
  if (!card) return null;
  const { own, send, busy } = card;
  return (
    <div className="approval-own">
      <OwnWordsField
        value={own.text}
        onChange={own.set}
        onEnter={send}
        onWriting={own.setWriting}
        besideValue={besideValue}
        disabled={busy}
      />
    </div>
  );
}

/** Enter / Esc answer the card while it owns the keyboard; in its fields Esc only leaves the field. */
function useApprovalKeys(
  ref: RefObject<HTMLElement | null>,
  decided: boolean,
  interactive: boolean,
  settling: { current: () => boolean },
  live: { current: ApprovalLiveState },
  hold: ApprovalHold
): void {
  // Off screen (retained or parked conversation) the card owns no key
  // listener; it binds again when its conversation is shown.
  useEffect(() => {
    const node = ref.current;
    if (!node || decided || !interactive) return undefined;
    const unbind = bindCardKeys(node, (event) => {
      const target = event.target instanceof Node ? event.target : null;
      const inside = Boolean(target && node.contains(target));
      const inField = isTypingTarget(event.target);
      const state = live.current;
      const handled = () => {
        event.preventDefault();
        event.stopPropagation();
      };
      if (inField && inside && event.key === 'Escape') {
        handled();
        return node.focus({ preventScroll: true });
      }
      const ownField = inside && event.target instanceof HTMLInputElement && state.fieldKeys;
      if (!ownField && (!hold.armed || inField || !keysOpen(node, document.activeElement))) return;
      if (!document.hasFocus()) return;
      if (event.key === 'Escape') {
        // Like Enter, a key meant for the previous card never lands here.
        if (settling.current()) return handled();
        handled();
        if (state.leave) state.press(state.leave);
        return;
      }
      if (event.key !== 'Enter') return;
      // A focused button answers Enter itself (native activation), except in
      // the first moment, so a key meant for the previous card never lands here.
      const control = event.target instanceof Element && event.target.closest('button, a');
      if (settling.current()) return handled();
      if (control && inside) return;
      const answer = ownField ? state.fieldAnswer : state.enterAnswer;
      if (!answer) return;
      handled();
      state.press(answer);
    });
    const unwatch = watchApprovalKeys(node, hold);
    return () => {
      unbind();
      unwatch();
    };
  }, [ref, decided, interactive, settling, live, hold]);
}

export function ApprovalPrompt(props: ApprovalPromptProps) {
  const {
    title,
    favicon,
    icon,
    service,
    tooltip,
    announce,
    describedBy,
    requester,
    target,
    sessionLink,
    onClose,
    queue,
    expiresAt,
    deadline,
    corner,
    buttons: answers,
    focus,
    enterAllows,
    own,
    onSend,
    status,
    error,
    busy = false,
    kind,
    agentMode = false,
    data,
    children,
  } = props;
  const titleId = useId();
  const ref = useRef<HTMLElement | null>(null);
  const mountedAt = useRef(Date.now());
  // Put in front, it is as new to the user as one that just came: a press meant for what it came up over is not its own.
  const interactive = useSurfaceInteractive();
  useLayoutEffect(() => {
    if (interactive) mountedAt.current = Date.now();
  }, [interactive]);
  const now = useNow(Boolean(expiresAt || deadline) && !status);
  const openSession = useOpenSession();
  const decided = Boolean(status);
  const phone = usePhoneSurfaceMarked();
  const typed = Boolean(own?.typed && onSend);
  const sendButton: ApprovalButton = {
    label: t('Send'),
    tone: 'primary',
    onClick: () => onSend?.(own?.text.trim() ?? ''),
  };
  const closeButton: ApprovalButton | undefined = onClose && { label: t('Close'), onClick: onClose };
  const buttons = typed ? [...answers.filter((button) => button.deny), sendButton] : answers;
  const primaryIndex = buttons.findIndex((button) => button.tone);
  const denyIndex = buttons.findIndex((button) => button.deny);
  const primaryIsAlways = Boolean(buttons[primaryIndex]?.always);
  let initialIndex = (focus === 'deny' || primaryIsAlways) && denyIndex >= 0 ? denyIndex : primaryIndex;
  if (focus === 'card') initialIndex = -1;

  // The one dispatch path of an accepted decision (click, pane Enter, Esc):
  // it restarts every other card's settle window before the answer goes out.
  const ownDecision = useRef(0);
  const press = (button: ApprovalButton) => {
    if (button.disabled || busy) return;
    noteApprovalDecision();
    ownDecision.current = lastDecisionAt;
    button.onClick?.();
  };
  // Read during render: by the effects the commit may already have hidden the composer and dropped its focus.
  // A static render (renderToStaticMarkup) has no document.
  const [arrival] = useState(() => (typeof document === 'undefined' ? null : document.activeElement));
  const hold = useApprovalHold(ref, decided, arrival);
  const settling = useRef(() => settleLeft(Math.max(mountedAt.current, hold.since)) > 0);
  // A press meant for the previous card answers nothing here: one that began while this card settles, or, for a held
  // Space, before it was there.
  const earlyPointer = useRef(false);
  const notePointer = () => {
    const decidedAt = lastDecisionAt === ownDecision.current ? 0 : lastDecisionAt;
    earlyPointer.current = settleLeft(mountedAt.current, decidedAt) > 0;
  };
  const guardKeys = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === 'Enter' && settling.current()) event.preventDefault();
    if (event.key !== ' ') return;
    if (event.type === 'keydown' && !event.repeat) hold.space = !settling.current();
    if (!hold.space) event.preventDefault();
    if (event.type === 'keyup') hold.space = false;
  };
  const enterPresses = enterAllows && !primaryIsAlways && focus !== 'card';
  const state: ApprovalLiveState = {
    press,
    leave: closeButton ?? buttons[denyIndex],
    enterAnswer: enterPresses ? buttons[primaryIndex] : undefined,
    fieldAnswer: answers.find((button) => button.tone),
    fieldKeys: focus === 'card',
  };
  const live = useRef(state);
  live.current = state;
  useApprovalKeys(ref, decided, interactive, settling, live, hold);

  const left = expiresAt && !status ? t('{{left}} left', { left: clock(expiresAt - now) }) : '';
  const cornerText = corner ?? left;
  const pageIcon = safeApprovalImageUrl(favicon, MAX_FAVICON_URL_CHARS);
  return (
    <section
      ref={ref}
      tabIndex={-1}
      className="approval-prompt"
      role="alertdialog"
      aria-labelledby={titleId}
      aria-describedby={describedBy}
      data-tone={decided ? 'done' : 'need'}
      data-approval={kind}
      data-agent-mode={agentMode || undefined}
      data-settled={decided || undefined}
      aria-busy={busy || undefined}
      {...data}
    >
      <header className="composer-island-phead approval-head">
        <h3 id={titleId} className="composer-island-tab approval-title" title={service ? undefined : tooltip}>
          {(pageIcon || icon) && (
            <span className="approval-mark" aria-hidden="true">
              {pageIcon ? <img className="approval-favicon" src={pageIcon} alt="" /> : icon}
            </span>
          )}
          <span>{spelled(title)}</span>
        </h3>
        <span className="composer-island-phead-meta approval-who">
          {service && (
            <span className="approval-service" title={tooltip}>
              {spelled(service)}
            </span>
          )}
          {requester && (
            <span className="approval-asker" title={requester}>
              {spelled(requester)}
            </span>
          )}
          {target && (
            <span className="approval-asker" data-session="" title={target.name}>
              {spelled(target.name)}
            </span>
          )}
          {sessionLink && (
            <button
              type="button"
              className="approval-link"
              onClick={() => (sessionLink.handoff ? openAnySession : openSession)(sessionLink.sessionId)}
            >
              {sessionLink.label}
            </button>
          )}
          {cornerText && <span className="approval-corner">{cornerText}</span>}
          <b className="approval-queue">{queue || (deadline && !status ? deadlineText(deadline - now) : '')}</b>
        </span>
        {closeButton && !status && (
          <button
            type="button"
            className="approval-close"
            aria-label={closeButton.label}
            aria-keyshortcuts="Escape"
            title={closeButton.label}
            disabled={busy}
            onPointerDown={notePointer}
            onClick={(event) => {
              if (!(earlyPointer.current && event.detail > 0)) press(closeButton);
            }}
          >
            <X aria-hidden="true" />
          </button>
        )}
      </header>
      {announce !== undefined && (
        <span className="sr-only" role="status">
          {announce}
        </span>
      )}
      <ApprovalScroll className="approval-body">
        <OwnWordsContext
          value={own && onSend && !status ? { own, send: () => typed && press(sendButton), busy } : null}
        >
          <PressGuardContext value={{ down: notePointer, early: earlyPointer }}>{children}</PressGuardContext>
        </OwnWordsContext>
        {error && <ErrorNotice {...screenNoticeProps(error)} />}
      </ApprovalScroll>
      {(status || buttons.length > 0) && (
        <footer className="composer-island-panel-foot">
          {status ? (
            <p className="approval-status" role="status">
              {status}
            </p>
          ) : (
            <>
              {own?.writing && !phone && (
                <span className="approval-keys">{t('Enter to send · Shift+Enter for a new line')}</span>
              )}
              <div className="composer-island-panel-foot-end approval-buttons" data-count={buttons.length}>
                {buttons.map((button, index) => {
                  let shortcut = '';
                  if (button.deny) shortcut = 'Esc';
                  else if (index === primaryIndex && enterPresses) shortcut = 'Enter';
                  const pointerOnly = !enterAllows && !button.deny && button !== sendButton;
                  const filled = button.tone && !pointerOnly;
                  const blockKey = (event: KeyboardEvent<HTMLButtonElement>) => {
                    if (pointerOnly && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                    else guardKeys(event);
                  };
                  return (
                    <button
                      // biome-ignore lint/suspicious/noArrayIndexKey: buttons are positional and never reorder
                      key={index}
                      type="button"
                      className={`composer-island-button approval-button${filled ? ' composer-island-button-primary' : ''}`}
                      data-tone={button.tone}
                      data-deny={button.deny || undefined}
                      data-initial={index === initialIndex || undefined}
                      disabled={busy || button.disabled}
                      title={button.hint || button.label}
                      aria-describedby={button.hint ? `${titleId}-hint-${index}` : undefined}
                      aria-keyshortcuts={shortcut === 'Esc' ? 'Escape' : shortcut || undefined}
                      data-pointer-only={pointerOnly || undefined}
                      onKeyDown={blockKey}
                      // Space clicks as its keyup's default action.
                      onKeyUp={blockKey}
                      onPointerDown={notePointer}
                      // A click no pointer made (a key's, assistive technology's) has detail 0.
                      onClick={(event) => {
                        if (!(earlyPointer.current && event.detail > 0)) press(button);
                      }}
                    >
                      <span className="approval-button-label">{button.label}</span>
                    </button>
                  );
                })}
                {/* The hints as accessible descriptions only; never drawn. */}
                {buttons.map((button, index) =>
                  button.hint ? (
                    // biome-ignore lint/suspicious/noArrayIndexKey: buttons are positional and never reorder
                    <span key={index} id={`${titleId}-hint-${index}`} hidden>
                      {button.hint}
                    </span>
                  ) : null
                )}
              </div>
            </>
          )}
        </footer>
      )}
    </section>
  );
}

export type ApprovalWordsForm = 'mono' | 'text' | 'diff';

/** The most lines a request's exact words show (15-approval-prompt.css), and the fewest a short pane leaves of them. */
const WORD_LINES = 13;
const FLOOR_LINES = 3;
/** The least a thumb shrinks to. */
const THUMB_HEIGHT = 24;

/** How much of the line at the box's bottom edge that edge would cut. */
function cutLine(box: HTMLElement, line: number): number {
  let start = 0;
  for (const row of box.querySelectorAll<HTMLElement>('.approval-diff > *')) {
    const top = row.offsetTop - box.offsetTop;
    if (top > box.clientHeight) break;
    start = top;
  }
  return (box.clientHeight - start) % line;
}

/** Unscrolled, a command, a text or a change ends on a whole line: at its full height the box ends there, in a pane that
 *  leaves it less the rest of the line is hidden (the box must stay free to grow with the pane). */
function endOnLine(box: HTMLElement, line: number, open: boolean): void {
  const resting = open || box.scrollTop < 1;
  if (resting) box.style.maxHeight = '';
  const cut = resting && line > 0 && box.scrollHeight > box.clientHeight + 1 ? cutLine(box, line) : 0;
  const full = box.clientHeight >= WORD_LINES * line - 1;
  if (full && cut >= 1) box.style.maxHeight = `${box.clientHeight - cut}px`;
  box.style.clipPath = !full && cut >= 1 ? `inset(0 0 ${cut}px)` : '';
}

/** Scrolls the card's body, and nothing around it, until `node` is in view. */
function showInBody(node: HTMLElement): void {
  const body = node.closest<HTMLElement>('.approval-body > .approval-scroll');
  if (!body) return;
  const below = node.getBoundingClientRect().bottom - body.getBoundingClientRect().bottom;
  const inset = Number.parseFloat(window.getComputedStyle(body).paddingBottom) || 0;
  if (below + inset > 0) body.scrollTop += below + inset;
}

/** A box that scrolls in place under a thin thumb; while it does, the keyboard's arrows move it. Words that do not fit it
 *  say so with "Show more", which shows them whole and goes to their end. */
function ApprovalScroll({
  className,
  form,
  whole = false,
  children,
}: {
  className: string;
  /** What the request's exact words are; the card's body has none. */
  form?: ApprovalWordsForm;
  /** Shown whole from the start: a press brought these words up. */
  whole?: boolean;
  children: ReactNode;
}) {
  const [scrolls, setScrolls] = useState(false);
  const [open, setOpen] = useState(whole);
  const boxRef = useRef<HTMLElement | null>(null);
  const barRef = useRef<HTMLElement | null>(null);
  const moreRef = useRef<HTMLButtonElement | null>(null);
  // Every render: what the box holds may have changed, and with it what is watched.
  useLayoutEffect(() => {
    const box = boxRef.current;
    const bar = barRef.current;
    if (!box || !bar) return;
    const measure = () => {
      const line = Number.parseFloat(window.getComputedStyle(box).lineHeight) || 0;
      if (form) endOnLine(box, line, open);
      const where = form ? null : box.querySelector<HTMLElement>('.approval-where');
      if (where)
        bar.parentElement?.style.setProperty('--approval-where-end', `${where.offsetTop + where.offsetHeight}px`);
      const over = box.scrollHeight - box.clientHeight;
      setScrolls(over > 1);
      box.parentElement?.toggleAttribute('data-tall', box.scrollHeight > FLOOR_LINES * line + 1);
      if (over <= 1) return;
      const height = Math.max(THUMB_HEIGHT, (box.clientHeight * box.clientHeight) / box.scrollHeight);
      bar.style.height = `${height}px`;
      bar.style.top = `${box.offsetTop + (box.scrollTop / over) * (box.clientHeight - height)}px`;
    };
    const sizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    const watch = () => {
      for (const child of box.children) sizes?.observe(child);
    };
    // Words that come to be cut add their "Show more" without a render of the body around them.
    const parts = new window.MutationObserver(() => {
      watch();
      measure();
    });
    measure();
    box.addEventListener('scroll', measure, { passive: true });
    sizes?.observe(box);
    watch();
    parts.observe(box, { childList: true });
    return () => {
      box.removeEventListener('scroll', measure);
      sizes?.disconnect();
      parts.disconnect();
    };
  });
  useLayoutEffect(() => {
    if (open && moreRef.current) showInBody(moreRef.current);
  }, [open]);
  return (
    <>
      <div className={className} data-form={form} data-open={open || undefined}>
        <section
          ref={boxRef}
          className="approval-scroll"
          aria-label={scrolls ? t('Details') : undefined}
          tabIndex={scrolls && form !== 'text' ? 0 : undefined}
        >
          {children}
        </section>
        <i ref={barRef} className="approval-sbar" data-shown={scrolls || undefined} aria-hidden="true" />
      </div>
      {form && !whole && (scrolls || open) && <MoreButton ref={moreRef} open={open} onToggle={() => setOpen(!open)} />}
    </>
  );
}

function MoreButton({
  ref,
  open,
  label = t('Show more'),
  onToggle,
}: {
  ref?: RefObject<HTMLButtonElement | null>;
  open: boolean;
  label?: string;
  onToggle(): void;
}) {
  return (
    <button ref={ref} type="button" className="approval-more" aria-expanded={open} onClick={onToggle}>
      {open ? t('Show less') : label}
      <ChevronDown aria-hidden="true" />
    </button>
  );
}

/** The exact command, text or change: thirteen lines, then it scrolls in place, or stands whole after "Show more". */
export function ApprovalWords({
  form,
  className = '',
  whole,
  children,
}: {
  form: ApprovalWordsForm;
  className?: string;
  whole?: boolean;
  children: ReactNode;
}) {
  return (
    <ApprovalScroll className={`approval-words ${className}`.trim()} form={form} whole={whole}>
      {children}
    </ApprovalScroll>
  );
}

/** The request as it was sent, behind "Show more" or `label`; `beside`: a way that stands on the same line. */
export function ApprovalRaw({ text, label, beside }: { text: string; label?: string; beside?: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      {open && (
        <ApprovalWords form="mono" whole>
          <pre className="approval-detail">{spelled(text)}</pre>
        </ApprovalWords>
      )}
      {beside ? (
        <div className="approval-ways">
          <MoreButton open={open} label={label} onToggle={() => setOpen(!open)} />
          {beside}
        </div>
      ) : (
        <MoreButton open={open} label={label} onToggle={() => setOpen(!open)} />
      )}
    </>
  );
}

/** Text a page or an agent wrote, a mark that would turn how it reads (a right-to-left override) spelled out instead. */
export const spelled = (text: string): string =>
  text.replace(/[\u202a-\u202e\u2066-\u2069]/g, (mark) => `\\u{${mark.charCodeAt(0).toString(16).toUpperCase()}}`);

/** What the request is about, with its picture beside it while there is width; `below`: what ends the left column there. */
export function ApprovalTop({
  visual,
  below,
  children,
}: {
  visual?: ReactNode;
  below?: ReactNode;
  children?: ReactNode;
}) {
  const about = Children.toArray(children);
  if (!visual && !below && !about.length) return null;
  return (
    // Marked rather than asked of `:has()`: that restyles all of it at every key typed in the box within.
    <div className="approval-top" data-visual={visual ? '' : undefined}>
      {about.length > 0 && <div className="approval-about">{about}</div>}
      {visual && <div className="approval-visual">{visual}</div>}
      {below}
    </div>
  );
}

/** What the agent wrote; a line it numbered hangs under its own number. */
export function ApprovalText({ children }: { children: string }) {
  return (
    <p className="approval-text">
      {spelled(children)
        .split(/^/m)
        .map((line, index) => {
          const [, number, words] = /^\s*(\d+[.)])\s+(.*\S)\s*$/.exec(line) ?? [];
          if (!number) return line;
          return (
            // biome-ignore lint/suspicious/noArrayIndexKey: lines are positional and never reorder
            <span key={index} className="approval-step">
              <span>{number}</span> <span>{words}</span>
            </span>
          );
        })}
    </p>
  );
}

/** The end of an address that stays on one line with the mark after it. */
const ADDRESS_END = 6;

/** Where it happens: the page's or the window's name, one line of it, and its whole address. A press opens the page: on a
 *  phone the whole row, with a small picture of it. */
export function ApprovalWhere({
  name = '',
  address = '',
  picture,
  onOpen,
  disabled,
}: {
  name?: string;
  address?: string;
  picture?: string;
  onOpen?: () => void;
  disabled?: boolean;
}) {
  const phone = usePhoneSurfaceMarked();
  const pressed = useGuardedPress(onOpen);
  const said = spelled(address);
  const end = onOpen && !phone ? said.length - ADDRESS_END : said.length;
  const words = (
    <>
      {name && (
        <span className="approval-where-name" title={spelled(name)}>
          {spelled(name)}
        </span>
      )}
      {name && address && ' '}
      {address && (
        <span className="approval-where-address">
          {said.slice(0, end)}
          {onOpen && !phone && (
            <span className="approval-where-end">
              {said.slice(end)}
              <ExternalLink aria-hidden="true" />
            </span>
          )}
        </span>
      )}
    </>
  );
  if (!onOpen) return <p className="approval-where">{words}</p>;
  return (
    <button
      type="button"
      className={phone ? 'approval-page-row' : 'approval-where'}
      aria-label={`${t('Open page')}: ${name || address}`}
      disabled={disabled}
      {...pressed}
    >
      {phone ? (
        <>
          {picture && <img src={picture} alt="" />}
          <span>{words}</span>
          <ExternalLink aria-hidden="true" />
        </>
      ) : (
        words
      )}
    </button>
  );
}

interface Way {
  label: string;
  disabled?: boolean;
  onClick(): void;
}

/** A way that answers nothing: underlined words in the text of a card. */
export function ApprovalWayButton({ label, disabled, onClick }: Way) {
  const pressed = useGuardedPress(onClick);
  return (
    <button type="button" className="approval-way" disabled={disabled} {...pressed}>
      {label}
    </button>
  );
}

/** One on a line of its own, after the question it follows (`lead`). */
export function ApprovalWay({ lead, ...way }: Way & { lead?: string }) {
  return (
    <p className="approval-way-line">
      {lead && <span>{lead} </span>}
      <ApprovalWayButton {...way} />
    </p>
  );
}

/** Whom or what it reaches: the receiver, the site, the amount. */
export function ApprovalTarget({
  main,
  sub,
  warn = false,
  title,
  className = '',
}: {
  main: string;
  sub?: string;
  warn?: boolean;
  title?: string;
  className?: string;
}) {
  return (
    <p className={`approval-target ${className}`.trim()} data-warn={warn || undefined} title={title}>
      <b>{spelled(main)}</b>
      {sub && <small> {spelled(sub)}</small>}
    </p>
  );
}

export interface ApprovalFact {
  /** Without one the value is a sentence across the row. */
  label?: string;
  value: string;
  code?: boolean;
  title?: string;
}

/** The request's names and values. */
export function ApprovalFacts({ facts }: { facts: readonly ApprovalFact[] }) {
  if (!facts.length) return null;
  return (
    <dl className="approval-fields">
      {facts.map((fact, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a request's facts are positional and never reorder
        <div key={index} data-sentence={fact.label ? undefined : ''}>
          {fact.label && <dt>{spelled(fact.label)}</dt>}
          <dd title={fact.title}>{fact.code ? <code>{spelled(fact.value)}</code> : spelled(fact.value)}</dd>
        </div>
      ))}
    </dl>
  );
}

/** The app's task-session opener: opens any session by id. */
const openAnySession = (sessionId: string) =>
  window.dispatchEvent(new CustomEvent(OPEN_TASK_SESSION_EVENT, { detail: { sessionId } }));

/** The dock's opener; off the dock (a floating or held card) the app's
 *  task-session opener. */
function useOpenSession(): (sessionId: string) => void {
  return useContext(ApprovalOpenSessionContext) ?? openAnySession;
}
