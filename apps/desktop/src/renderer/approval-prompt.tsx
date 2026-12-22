import {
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
import { ImageLightbox } from './image-lightbox';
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
const settleLeft = (mountedAt: number) =>
  Math.max(0, KEY_SETTLE_MS - (Date.now() - Math.max(mountedAt, lastDecisionAt)));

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

/** A URL as the plate's dimmed address: site and path only, no scheme, query, fragment, or trailing slash. */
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
/** Cropped ask-time page snapshot with an optional target highlight box; clicking enlarges it in the image lightbox. */
export function ApprovalPageSnapshot({ snapshot, label }: { snapshot: ApprovalPageSnapshotData; label?: string }) {
  const [open, setOpen] = useState(false);
  const box = snapshot.targetBox;
  const highlight = box
    ? {
        left: box.x / snapshot.width,
        top: box.y / snapshot.height,
        width: box.width / snapshot.width,
        height: box.height / snapshot.height,
        aspectRatio: snapshot.width / snapshot.height,
      }
    : undefined;
  const title = label?.trim() || t('Open image');
  return (
    <>
      <button
        type="button"
        className="approval-page-snapshot"
        aria-label={t('Open image')}
        data-tooltip={t('Open image')}
        onClick={(event) => {
          event.stopPropagation();
          setOpen(true);
        }}
      >
        <img src={snapshot.dataUrl} alt="" />
        {box && (
          <span
            className="approval-target-box"
            aria-hidden="true"
            style={{
              left: `${(box.x / snapshot.width) * 100}%`,
              top: `${(box.y / snapshot.height) * 100}%`,
              width: `${(box.width / snapshot.width) * 100}%`,
              height: `${(box.height / snapshot.height) * 100}%`,
            }}
          />
        )}
      </button>
      {open && (
        <ImageLightbox
          items={[{ id: 'approval-snapshot', src: snapshot.dataUrl, name: title, highlight }]}
          startId="approval-snapshot"
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

/** The plate's header line: what the request touches and where. */
export interface ApprovalPlateHead {
  /** The site's favicon; `icon` stands in without one. */
  favicon?: string;
  icon?: ReactNode;
  /** The page's title, or the source's name ("Terminal", "Gmail"). */
  title: string;
  /** The raw name behind a friendly title (its tooltip). */
  tooltip?: string;
  /** Dimmed after the title: the page's address, a folder, an endpoint. */
  address?: string;
  /** Bound web page: keep the real address fully visible on its own wrapping
   *  line so a long page title can never truncate or push it out of the plate. */
  pinAddress?: boolean;
}

/** A sign-in's head, in place of the title row and the plate: the site's icon, the title and, unless it says nothing new, a
 *  line under it. */
export interface ApprovalSiteHead {
  /** The site's favicon; `icon` stands in without one. */
  favicon?: string;
  icon: ReactNode;
  /** '' leaves the title alone beside the icon. */
  line: string;
  /** Said politely to a screen reader when it changes ('' says nothing). */
  announce: string;
}

export interface ApprovalPromptProps {
  /** The question ("이 메일을 보낼까요?"). */
  title: string;
  tone?: 'need' | 'done';
  /** "사무관 › Worker", the bot's name, or Lead. */
  requester: string;
  /** A session this chat handed work to whose request this is: the amber
   *  chip beside the requester. */
  target?: { name: string } | null;
  /** A sub-agent's own session: the "세션 열기" link. `handoff`: a session
   *  this chat handed work to, opened as any session is (not as a sub-agent). */
  sessionLink?: { sessionId: string; label: string; handoff?: boolean } | null;
  /** "1/2" when more requests wait (the dock: "1/N" for another session's too). */
  queue?: string;
  /** The timer's end ("0:28 남음"), or a fixed corner text. */
  expiresAt?: number;
  /** When the request lapses: the top-left "15분 안에" (in place of the queue). */
  deadline?: number;
  corner?: string;
  /** The plate's header; a plate without one is rows alone. */
  head?: ApprovalPlateHead;
  site?: ApprovalSiteHead;
  /** The plate's picture: the page, the diff, the document pages. */
  visual?: ReactNode;
  /** The plate's rows: the command, the message, the files, the fields. */
  preview?: ReactNode;
  /** Rows shown only once the header's chevron opens the whole request. */
  more?: ReactNode;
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
    tone = 'need',
    requester,
    target,
    sessionLink,
    queue,
    expiresAt,
    deadline,
    corner,
    head,
    site,
    visual,
    preview,
    more,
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
  const press = (button: ApprovalButton) => {
    if (button.disabled || busy) return;
    noteApprovalDecision();
    if (button.deny && onDeny) return onDeny('');
    button.onClick?.();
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
  return (
    <section
      ref={ref}
      tabIndex={-1}
      className="approval-prompt"
      role="alertdialog"
      aria-labelledby={titleId}
      data-tone={decided ? 'done' : tone}
      data-approval={kind}
      data-agent-mode={agentMode || undefined}
      data-settled={decided || undefined}
      aria-busy={busy || undefined}
      {...data}
    >
      {site ? (
        <ApprovalSite head={site} title={title} titleId={titleId} />
      ) : (
        <div className="approval-title-row">
          <h3 id={titleId} className="approval-title">
            {title}
          </h3>
        </div>
      )}
      {(head || visual || preview) && <ApprovalPlate head={head} visual={visual} rows={preview} more={more} />}
      {children}
      {error && <ErrorNotice {...screenNoticeProps(error)} />}
      <div className="approval-actions">
        <span className="approval-lead">
          <span className="approval-queue">{queue || (deadline && !status ? deadlineText(deadline - now) : '')}</span>
          {cornerText && <span className="approval-corner">{cornerText}</span>}
          {(requester || target || sessionLink) && (
            <span className="approval-who">
              {requester && (
                <span className="approval-chip" title={requester}>
                  <span className="approval-chip-name">{requester}</span>
                </span>
              )}
              {target && (
                <span className="approval-chip approval-target-chip" title={target.name}>
                  <span className="approval-chip-name">{target.name}</span>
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
            </span>
          )}
        </span>
        {status ? (
          <p className="approval-status" role="status">
            {status}
          </p>
        ) : (
          buttons.length > 0 && (
            <div className="approval-buttons" data-count={buttons.length}>
              {buttons.map((button, index) => {
                let shortcut = '';
                if (button.deny) shortcut = 'Esc';
                else if (index === primaryIndex && enterPresses) shortcut = 'Enter';
                const pointerOnly = !enterAllows && !button.deny;
                const blockKey = (event: KeyboardEvent<HTMLButtonElement>) => {
                  if (pointerOnly && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                };
                return (
                  <button
                    // biome-ignore lint/suspicious/noArrayIndexKey: buttons are positional and never reorder
                    key={index}
                    type="button"
                    className="approval-button"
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
                    onClick={() => press(button)}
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
      </div>
    </section>
  );
}

function ApprovalSite({ head, title, titleId }: { head: ApprovalSiteHead; title: string; titleId: string }) {
  const favicon = safeApprovalImageUrl(head.favicon, MAX_FAVICON_URL_CHARS);
  return (
    <div className="approval-site">
      <span className="approval-site-icon" aria-hidden="true">
        {favicon ? <img src={favicon} alt="" /> : head.icon}
      </span>
      <div className="approval-site-text">
        <h3 id={titleId} className="approval-title">
          {title}
        </h3>
        {head.line && <p className="approval-site-line">{head.line}</p>}
        <span className="sr-only" role="status">
          {head.announce}
        </span>
      </div>
    </div>
  );
}

/** Rows show four lines, eight once the header's chevron opens them; past that
 *  they scroll inside the plate under a thin overlay thumb, the edge with more
 *  fading. */
function ApprovalPlate({
  head,
  visual,
  rows,
  more,
}: {
  head?: ApprovalPlateHead;
  visual?: ReactNode;
  rows?: ReactNode;
  more?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [scrolls, setScrolls] = useState(false);
  const scrollRef = useRef<HTMLElement | null>(null);
  const barRef = useRef<HTMLElement | null>(null);
  // Every render: the rows' content, the chevron and the plate's width all move the thumb.
  useLayoutEffect(() => {
    const box = scrollRef.current;
    const bar = barRef.current;
    if (!box || !bar) return;
    const edge = () => {
      const over = box.scrollHeight > box.clientHeight + 1;
      box.toggleAttribute('data-more', over && box.scrollTop + box.clientHeight < box.scrollHeight - 1);
      box.toggleAttribute('data-less', over && box.scrollTop > 1);
      setScrolls(over);
      if (!over) return;
      bar.style.height = `${(box.clientHeight * box.clientHeight) / box.scrollHeight}px`;
      bar.style.top = `${box.offsetTop + (box.scrollTop / box.scrollHeight) * box.clientHeight}px`;
    };
    edge();
    box.addEventListener('scroll', edge, { passive: true });
    window.addEventListener('resize', edge);
    return () => {
      box.removeEventListener('scroll', edge);
      window.removeEventListener('resize', edge);
    };
  });
  const openable = Boolean(more) || scrolls || open;
  const hasRows = Boolean(rows) || (open && Boolean(more));
  const favicon = safeApprovalImageUrl(head?.favicon, MAX_FAVICON_URL_CHARS);
  const pinnedAddress = Boolean(head?.pinAddress && head.address);
  return (
    <div className="approval-preview" data-visual={visual ? '' : undefined}>
      {head && (
        <div className="approval-plate-head" data-pinned-address={pinnedAddress ? '' : undefined}>
          {favicon ? (
            <img className="approval-favicon" src={favicon} alt="" />
          ) : (
            <span className="approval-plate-mark" aria-hidden="true">
              {head.icon}
            </span>
          )}
          {pinnedAddress ? (
            <span className="approval-plate-head-text">
              <span className="approval-plate-title" title={head.tooltip || head.title}>
                {head.title}
              </span>
              <span className="approval-plate-address" title={head.address}>
                {head.address}
              </span>
            </span>
          ) : (
            <>
              <span className="approval-plate-title" title={head.tooltip}>
                {head.title}
              </span>
              {head.address && (
                <span className="approval-plate-address" title={head.address}>
                  {head.address}
                </span>
              )}
            </>
          )}
          {openable && (
            <button
              type="button"
              className="approval-plate-toggle"
              aria-expanded={open}
              aria-label={open ? t('Show less') : t('Show more')}
              title={open ? t('Show less') : t('Show more')}
              onClick={() => setOpen(!open)}
            >
              <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
                <path d="m6 9 6 6 6-6" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
              </svg>
            </button>
          )}
        </div>
      )}
      {(visual || hasRows) && (
        <div className="approval-plate-body">
          {visual && <div className="approval-visual">{visual}</div>}
          {hasRows && (
            <div className="approval-rows" data-scrolls={scrolls || undefined}>
              {/* Rows that scroll take the keyboard's arrows. */}
              <section
                ref={scrollRef}
                className="approval-rows-scroll"
                aria-label={t('Details')}
                tabIndex={scrolls ? 0 : undefined}
                data-open={open || undefined}
              >
                {rows}
                {open && more}
              </section>
              <i ref={barRef} className="approval-sbar" aria-hidden="true" />
            </div>
          )}
        </div>
      )}
    </div>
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

/** One preview row: a pixel icon, the main line and an optional sub line. */
export function ApprovalPreviewRow({
  icon,
  main,
  sub,
  warn = false,
}: {
  icon: ReactNode;
  main: ReactNode;
  sub?: ReactNode;
  warn?: boolean;
}) {
  return (
    <div className="approval-preview-row" data-warn={warn || undefined}>
      {icon}
      <span className="approval-preview-text">
        <span className="approval-preview-main">{main}</span>
        {sub ? <small>{sub}</small> : null}
      </span>
    </div>
  );
}
