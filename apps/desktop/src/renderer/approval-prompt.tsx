import { ChevronDown } from 'lucide-react';
import {
  Children,
  type KeyboardEvent,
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
import { bindCardKeys, cardScrolledAway, isTypingTarget } from './question-card-keys';
import { useSurfaceActive } from './surface-activity';
import { touchPrimaryPointer } from './surface-input-focus';
import { isComposerComposing } from './use-composer-ime';

/** Opens a sub-agent's session from the card ("세션 열기"); provided by the dock. */
export const ApprovalOpenSessionContext = createContext<((sessionId: string) => void) | null>(null);

// A key that answered one card must not answer the next queued one: a card
// takes no key for a moment after it appears or after any card decided.
// 400 ms: long enough that the press that answered one card cannot answer the next, as is common practice.
const KEY_SETTLE_MS = 400;
let lastDecisionAt = 0;
export const noteApprovalDecision = () => {
  lastDecisionAt = Date.now();
};
/** Milliseconds left of a card's settling since it mounted at `mountedAt`. */
const settleLeft = (mountedAt: number, decidedAt = lastDecisionAt) =>
  Math.max(0, KEY_SETTLE_MS - (Date.now() - Math.max(mountedAt, decidedAt)));

export interface ApprovalButton {
  label: string;
  /** primary: the blue allow. */
  tone?: 'primary';
  /** deny: Esc's button; with `onDeny` a press denies at once, with no reason. */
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

export { type ApprovalPageBox, type ApprovalPageSnapshotData, parseApprovalPageSnapshot, safeApprovalImageUrl };
/** A picture on the card, enlarged by a press in the image lightbox. */
export function ApprovalPicture({
  src,
  alt = '',
  label,
  name,
  highlight,
}: {
  src: string;
  alt?: string;
  label: string;
  /** What the lightbox calls it. */
  name: string;
  /** The part the request is about, in fractions of the picture. */
  highlight?: LightboxItem['highlight'];
}) {
  const [open, setOpen] = useState(false);
  const at = (part: number) => `${part * 100}%`;
  return (
    <>
      <button
        type="button"
        className="approval-page-snapshot"
        aria-label={label}
        data-tooltip={label}
        onClick={(event) => {
          event.stopPropagation();
          setOpen(true);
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
export function ApprovalPageSnapshot({ snapshot, label }: { snapshot: ApprovalPageSnapshotData; label?: string }) {
  const { targetBox: box, width, height } = snapshot;
  return (
    <ApprovalPicture
      src={snapshot.dataUrl}
      label={t('Open image')}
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
  /** Another agent asking in this conversation ("Lead › Reviewer"); the conversation's own goes unnamed. */
  requester?: string;
  /** The session whose request this is, when it is another one's: one this chat handed work to, or a hand-over's. */
  target?: { name: string } | null;
  /** A sub-agent's own session: the "세션 열기" link. `handoff`: a session
   *  this chat handed work to, opened as any session is (not as a sub-agent). */
  sessionLink?: { sessionId: string; label: string; handoff?: boolean } | null;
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
   *  answer Enter, and Esc answers from its fields too. */
  focus: 'deny' | 'primary' | 'card';
  /** Enter allows (the primary); false for payment, delete, an Office rollback or
   *  recovery discard (shared/approval-enter-rule.ts) and unconfirmed targets. */
  enterAllows: boolean;
  /** Deny the request; the card always passes '' (no reason). */
  onDeny?: (reason: string) => void;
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

const idle = () => {
  const active = document.activeElement;
  return !active || active === document.body;
};

const OWN_KEY_CONTROLS = [
  'button',
  'a[href]',
  'summary',
  'select',
  'input',
  'textarea',
  'iframe',
  'webview',
  'embed',
  'object',
  'video[controls]',
  'audio[controls]',
  '[contenteditable]:not([contenteditable="false"])',
  '[aria-activedescendant]',
  '.monaco-editor',
  '.xterm',
  '[role="button"]',
  '[role="link"]',
  '[role^="menu"]',
  '[role="tab"]',
  '[role="tablist"]',
  '[role="tree"]',
  '[role="treeitem"]',
  '[role="treegrid"]',
  '[role="grid"]',
  '[role="gridcell"]',
  '[role="listbox"]',
  '[role="option"]',
  '[role="combobox"]',
  '[role="checkbox"]',
  '[role="switch"]',
  '[role="radio"]',
  '[role="radiogroup"]',
  '[role="toolbar"]',
  '[role="spinbutton"]',
  '[role="slider"]',
  '[role="scrollbar"]',
  '[role="textbox"]',
  '[role="searchbox"]',
].join(',');
const PASSIVE_ROLES = new Set([
  'log',
  'region',
  'article',
  'group',
  'document',
  'list',
  'listitem',
  'presentation',
  'none',
  'status',
  'feed',
  'main',
  'complementary',
  'generic',
  'figure',
  // Roles the conversation itself renders around its rows.
  'alert',
  'img',
  'tooltip',
  'note',
  'heading',
  'paragraph',
  'tabpanel',
]);
/** `active` or an ancestor up to `scope` (the card's pane) has key semantics of its own. */
const ownsItsKeys = (active: Element, scope: Element): boolean => {
  if (active.closest(OWN_KEY_CONTROLS)) return true;
  for (let node: Element | null = active; node; node = node === scope ? null : node.parentElement) {
    const role = node.getAttribute('role')?.trim().split(/\s+/)[0];
    if (role && !PASSIVE_ROLES.has(role)) return true;
  }
  return false;
};

function keysOpen(card: HTMLElement, active: Element | null): boolean {
  if (!active || active === document.body) return true;
  if (isTypingTarget(active)) return false;
  if (card.contains(active)) return true;
  const scope = card.closest('.conversation') ?? card;
  return scope.contains(active) && !ownsItsKeys(active, scope);
}

const phoneSurface = () => document.documentElement.hasAttribute('data-mixdog-mobile-tabs');

/** This conversation's composer field, when it held the caret as the card arrived. */
function arrivalComposer(scope: Element | null, arrival: Element | null): HTMLElement | null {
  if (!(arrival instanceof HTMLElement) || !scope?.contains(arrival) || !arrival.closest('.composer-input-row')) {
    return null;
  }
  return arrival;
}

const composerTyping = (field: HTMLElement): boolean => {
  const draft =
    field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement ? field.value : field.textContent;
  return Boolean(draft?.trim()) || isComposerComposing(field);
};

/** `arrival`: what held focus as the card rendered, before its commit hid the
 *  composer row. `armed` goes false when the user was typing there: their
 *  focus falls to the page with the row, and keys landing there are not
 *  meant for the card. */
function useApprovalInitialFocus(
  ref: RefObject<HTMLElement | null>,
  decided: boolean,
  arrival: Element | null,
  armed: { current: boolean }
) {
  useEffect(() => {
    const node = ref.current;
    if (!node || decided) return;
    if (cardScrolledAway(node)) {
      armed.current = false;
      return;
    }
    const composer = arrivalComposer(node.closest('.conversation'), arrival);
    const typing = Boolean(composer && composerTyping(composer));
    if (composer && !typing && document.activeElement === composer) composer.blur();
    const giveBack = () => {
      if (!composer?.isConnected || phoneSurface() || touchPrimaryPointer()) return;
      if (!idle() && !node.contains(document.activeElement)) return;
      composer.focus({ preventScroll: true });
    };
    if (typing) {
      armed.current = false;
      return giveBack;
    }
    if (!idle() && !node.contains(document.activeElement)) return;
    const target = node.querySelector<HTMLElement>('[data-initial]') ?? node;
    target.focus({ preventScroll: true });
    return giveBack;
  }, [ref, decided, arrival, armed]);
}

/** A disarmed card takes keys again once the user comes to it on purpose: a
 *  pointer press in it, or Tab moving focus into it. */
function useDeliberateArming(ref: RefObject<HTMLElement | null>, armed: { current: boolean }) {
  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    let tabbed = false;
    const noteKey = (event: globalThis.KeyboardEvent) => {
      tabbed = event.key === 'Tab';
    };
    const arm = () => {
      armed.current = true;
    };
    const armOnTab = () => {
      if (tabbed) arm();
    };
    document.addEventListener('keydown', noteKey, true);
    node.addEventListener('pointerdown', arm, true);
    node.addEventListener('focusin', armOnTab);
    return () => {
      document.removeEventListener('keydown', noteKey, true);
      node.removeEventListener('pointerdown', arm, true);
      node.removeEventListener('focusin', armOnTab);
    };
  }, [ref, armed]);
}

interface ApprovalLiveState {
  press(button: ApprovalButton): void;
  buttons: ApprovalButton[];
  primaryIndex: number;
  denyIndex: number;
  enterAllows: boolean | undefined;
  /** Enter and Esc in the card's own fields answer it. */
  fieldKeys: boolean;
}

/** Enter / Esc answer the card while it owns the keyboard. */
function useApprovalKeys(
  ref: RefObject<HTMLElement | null>,
  decided: boolean,
  mountedAt: { current: number },
  live: { current: ApprovalLiveState },
  armed: { current: boolean }
): void {
  // Off screen (retained or parked conversation) the card owns no key
  // listener; it binds again when its conversation is shown.
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    const node = ref.current;
    if (!node || decided || !surfaceActive) return;
    return bindCardKeys(node, (event) => {
      const target = event.target instanceof Node ? event.target : null;
      const inside = Boolean(target && node.contains(target));
      const inField = isTypingTarget(event.target);
      const ownField = inField && inside && live.current.fieldKeys;
      if (!ownField && (!armed.current || inField || !keysOpen(node, document.activeElement))) return;
      if (!document.hasFocus()) return;
      const state = live.current;
      const settling = settleLeft(mountedAt.current) > 0;
      const handled = () => {
        event.preventDefault();
        event.stopPropagation();
      };
      if (event.key === 'Escape') {
        // Like Enter, a key meant for the previous card never lands here.
        if (settling) return handled();
        handled();
        if (state.denyIndex >= 0) state.press(state.buttons[state.denyIndex]);
        return;
      }
      if (event.key !== 'Enter') return;
      // A focused button answers Enter itself (native activation), except in
      // the first moment, so a key meant for the previous card never lands here.
      const control = event.target instanceof Element && event.target.closest('button, a');
      if (settling) return handled();
      if (control && inside) return;
      if (!(state.enterAllows || ownField) || state.primaryIndex < 0) return;
      handled();
      state.press(state.buttons[state.primaryIndex]);
    });
  }, [ref, decided, surfaceActive, mountedAt, live, armed]);
}

export function ApprovalPrompt(props: ApprovalPromptProps) {
  const {
    title,
    favicon,
    icon,
    service,
    tooltip,
    announce,
    requester,
    target,
    sessionLink,
    queue,
    expiresAt,
    deadline,
    corner,
    buttons,
    focus,
    enterAllows,
    onDeny,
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
  const now = useNow(Boolean(expiresAt || deadline) && !status);
  const openSession = useOpenSession();
  const decided = Boolean(status);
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
    if (button.deny && onDeny) return onDeny('');
    button.onClick?.();
  };
  // A press meant for the previous card answers nothing here: one that began while this card settles, or, for a held
  // Space, before it was there.
  const earlyPointer = useRef(false);
  const freshSpace = useRef(false);
  const notePointer = () => {
    const decidedAt = lastDecisionAt === ownDecision.current ? 0 : lastDecisionAt;
    earlyPointer.current = settleLeft(mountedAt.current, decidedAt) > 0;
  };
  const guardSpace = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key !== ' ') return;
    if (event.type === 'keydown' && !event.repeat) freshSpace.current = settleLeft(mountedAt.current) === 0;
    if (!freshSpace.current) event.preventDefault();
    if (event.type === 'keyup') freshSpace.current = false;
  };
  const enterPresses = enterAllows && !primaryIsAlways && focus !== 'card';
  const state = { press, buttons, primaryIndex, denyIndex, enterAllows: enterPresses, fieldKeys: focus === 'card' };
  const live = useRef(state);
  live.current = state;

  // Read during render: by the effects the commit may already have hidden the composer and dropped its focus.
  // A static render (renderToStaticMarkup) has no document.
  const [arrival] = useState(() => (typeof document === 'undefined' ? null : document.activeElement));
  const armed = useRef(true);
  useApprovalInitialFocus(ref, decided, arrival, armed);
  useDeliberateArming(ref, armed);
  useApprovalKeys(ref, decided, mountedAt, live, armed);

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
      </header>
      {announce !== undefined && (
        <span className="sr-only" role="status">
          {announce}
        </span>
      )}
      <ApprovalScroll className="approval-body">
        {children}
        {error && <ErrorNotice {...screenNoticeProps(error)} />}
      </ApprovalScroll>
      <footer className="composer-island-panel-foot">
        {status ? (
          <p className="approval-status" role="status">
            {status}
          </p>
        ) : (
          buttons.length > 0 && (
            <div className="composer-island-panel-foot-end approval-buttons" data-count={buttons.length}>
              {buttons.map((button, index) => {
                let shortcut = '';
                if (button.deny) shortcut = 'Esc';
                else if (index === primaryIndex && enterPresses) shortcut = 'Enter';
                const pointerOnly = !enterAllows && !button.deny;
                const filled = button.tone && !pointerOnly && buttons.length > 1;
                const blockKey = (event: KeyboardEvent<HTMLButtonElement>) => {
                  if (pointerOnly && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                  else guardSpace(event);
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
          )
        )}
      </footer>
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
  onToggle,
}: {
  ref?: RefObject<HTMLButtonElement | null>;
  open: boolean;
  onToggle(): void;
}) {
  return (
    <button ref={ref} type="button" className="approval-more" aria-expanded={open} onClick={onToggle}>
      {open ? t('Show less') : t('Show more')}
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

/** The request as it was sent, behind "Show more". */
export function ApprovalRaw({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      {open && (
        <ApprovalWords form="mono" whole>
          <pre className="approval-detail">{spelled(text)}</pre>
        </ApprovalWords>
      )}
      <MoreButton open={open} onToggle={() => setOpen(!open)} />
    </>
  );
}

/** Text a page or an agent wrote, a mark that would turn how it reads (a right-to-left override) spelled out instead. */
export const spelled = (text: string): string =>
  text.replace(/[\u202a-\u202e\u2066-\u2069]/g, (mark) => `\\u{${mark.charCodeAt(0).toString(16).toUpperCase()}}`);

/** What the request is about, with its picture beside it while there is width. */
export function ApprovalTop({ visual, children }: { visual?: ReactNode; children?: ReactNode }) {
  const about = Children.toArray(children);
  if (!visual && !about.length) return null;
  return (
    <div className="approval-top">
      {about.length > 0 && <div className="approval-about">{about}</div>}
      {visual && <div className="approval-visual">{visual}</div>}
    </div>
  );
}

/** Where it happens: the page's or the window's name, one line of it, and its whole address. */
export function ApprovalWhere({ name, address }: { name: string; address?: string }) {
  return (
    <p className="approval-where">
      <span className="approval-where-name" title={spelled(name)}>
        {spelled(name)}
      </span>
      {address && (
        <>
          {' '}
          <span className="approval-where-address">{spelled(address)}</span>
        </>
      )}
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
