import { ArrowLeft, X } from 'lucide-react';
import {
  type DOMAttributes,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  type SyntheticEvent,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';

import { coverConversation } from '../conversation-cover';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from '../ErrorNotice';
import { t } from '../i18n';
import { reducedMotion } from '../markdown-stream-fade';
import { useMobileBack } from '../mobile-back';
import { isPhoneSurfaceMarked, usePhoneSurfaceMarked } from '../mobile-surface';
import { centreOnPaneSurface } from '../pane-dialog-room';
import { isImeKey } from '../question-card-keys';
import { scrimDismiss } from '../scrim-dismiss';
import {
  FOCUSABLE_SELECTOR,
  isTabbableControl,
  isTopModal,
  openModal,
  portaledMenuOpen,
  refocusAfterModal,
  trapTab,
} from '../settings/dialog-modality';
import { acquireTitleBarDim } from '../titlebar-dim';
import { classes } from './classes';
import { Button } from './primitives';
import { pullAway } from './pull-away';
import './dialog.css';

/** `large` 1040 x 760: usage, statistics. `middle` 800: context and the editors. `small` 520: a few fields. `question`
 *  400: yes or no. Settings has a window of its own. */
export type DialogSize = 'large' | 'middle' | 'small' | 'question';

/** As dialog.css has it. */
const LEAVES_MS = 180;

/** The button at the end. */
interface MainButton {
  label: string;
  disabled?: boolean;
  /** Its work runs. The dialog is `locked` until it ends, so a refusal is seen. */
  busy?: boolean;
  danger?: boolean;
  /** It ends what is running, though it deletes nothing: like `danger`, never the first to have the focus. */
  interrupts?: boolean;
}

export type DialogProps = DialogFrame &
  (
    | {
        /** The card is a form, and `main` or Enter in a field submits it. */
        onSubmit(form: HTMLFormElement): void;
        /** An `onClick` of its own keeps the press from submitting. */
        main?: MainButton & { onClick?(): void };
      }
    | { onSubmit?: undefined; main?: MainButton & { onClick(): void } }
  );

interface DialogFrame {
  size: DialogSize;
  title: string;
  /** What the title means, as its tooltip. */
  hint?: string;
  /** Before the title: the sign of what is opened, 18 px. */
  icon?: ReactNode;
  /** Beside the title: a face, a `Chip`. */
  badge?: ReactNode;
  /** At the other end of the title's line, before the close button. */
  tools?: ReactNode;
  /** `large` only: the 240 px beside the page. A phone leaves it out: its choice needs another place there. */
  rail?: ReactNode;
  /** The close button, Escape, a press beside the card and a phone's back. */
  onClose(): void;
  /** The close button's name where "Close" says too little. */
  closeLabel?: string;
  /** Nothing closes it, and neither `main` nor Delete takes a press. While `main` is busy it is; false where closing is
   *  what ends that work. */
  locked?: boolean;
  /** Closing it is an answer (a request is declined, a run is stopped): a press beside the card does nothing, and Cancel
   *  stands for the close button and has the focus first. */
  mustAnswer?: boolean;

  /** A sentence over the rest: what a question asks about, what is about to happen. */
  text?: ReactNode;
  children?: ReactNode;
  /** The children bring their own edges and scroll themselves (context, statistics). */
  flush?: boolean;
  /** A `middle` one as high as a `large` one, whatever it holds. */
  tall?: boolean;
  /** The children fill the card to its edges, under the badge and the close button, and the title is only read out (an
   *  update's popup). On a phone it is a sheet at the foot of the screen, which a finger pulls away. */
  poster?: boolean;
  /** It takes the place of a popup or of the starter guide, in one frame: their dimmed ground stays, and whoever opened
   *  the first of them hands the focus back. */
  follows?: boolean;
  /** It goes: it gives the page and the focus back at once and fades from over what stands there. */
  leaving?: boolean;
  /** `leaving` is over: its caller takes it out. */
  onGone?(): void;

  /** Cancel stands before `main`. Another name for it ("Later"), which stands without a `main` too; false leaves it out
   *  (a notice with one button). */
  cancel?: string | false;
  /** Deletes what is edited: at the far left, and it asks first. */
  del?: { title: string; text: ReactNode; onDelete(): void; disabled?: boolean /** Opens asking. */; asking?: boolean };
  /** Further buttons after Delete, `quiet`. */
  left?: ReactNode;
  /** Over the buttons: a word on the thing itself (changed elsewhere). */
  notice?: ReactNode;
  /** Over the buttons: why the last press failed. */
  error?: ScreenNotice;

  /** An element in the pane that asked: the dialog covers that pane alone. */
  pane?: RefObject<Element | null>;
  /** Where the focus goes back; to what had it as the dialog opened when left out. */
  opener?: Element | null;
  /** What the card holds, on the card itself. */
  [mark: `data-${string}`]: string | undefined;
}

const NOT_TYPED = ['hidden', 'file', 'checkbox', 'radio', 'range', 'color', 'button', 'submit', 'reset', 'image']
  .map((type) => `[type="${type}"]`)
  .join();
/** `data-not-first`: the field opens a list as soon as it has the focus. */
const TYPED = `:is(textarea, input:not(${NOT_TYPED})):not(:disabled, [readonly], [tabindex="-1"], [data-not-first])`;

const controlsOf = (card: HTMLElement) => Array.from(card.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));

/** A list or a popover opened in the card answers Escape first. */
const popupOpen = (card: HTMLElement | null) =>
  portaledMenuOpen(card) ||
  Boolean(card?.querySelector('[aria-haspopup]:not([aria-haspopup="false"])[aria-expanded="true"]'));

const HANDED_ON = (
  'Click DoubleClick AuxClick ContextMenu PointerDown PointerMove PointerUp PointerCancel PointerOver PointerOut ' +
  'GotPointerCapture LostPointerCapture MouseDown MouseMove MouseUp MouseOver MouseOut TouchStart TouchMove TouchEnd ' +
  'TouchCancel Wheel KeyDown KeyUp BeforeInput Input Change Invalid Submit Reset Focus Blur Select Copy Cut Paste ' +
  'CompositionStart CompositionUpdate CompositionEnd DragStart Drag DragEnter DragOver DragLeave DragEnd Drop'
)
  .split(' ')
  .map((name) => `on${name}`);

/** Lifts a dialog's layer over what opened it and over every list and sheet still open, whatever level those have. */
function standAbove(layer: HTMLElement, openers: ReadonlyArray<Element | null | undefined>): void {
  const levelOf = (node: Element) => Number.parseInt(window.getComputedStyle(node).zIndex, 10) || 0;
  const under = [...openers, ...document.querySelectorAll('.mx-menu, [data-phone-sheet]')];
  let level = 0;
  for (const from of under)
    for (let node = from; node; node = node.parentElement) level = Math.max(level, levelOf(node));
  if (level <= levelOf(layer)) return;
  layer.style.zIndex = String(level + 1);
  layer.dataset.raised = '';
}

/** The layer's own handlers, and the end of every event at it. React hands an event in a portal on to what opened it in the
 *  code (a row that opens, a form that saves), though that is nowhere around it on the page. */
function sealed(own: DOMAttributes<HTMLElement>): DOMAttributes<HTMLElement> {
  const answers = own as Record<string, ((event: SyntheticEvent) => void) | undefined>;
  const handlers = HANDED_ON.map((name) => [
    name,
    (event: SyntheticEvent) => {
      // `stopPropagation` would take the event from the document's own listeners (a menu that closes), too.
      event.isPropagationStopped = () => true;
      answers[name]?.(event);
    },
  ]);
  return Object.fromEntries(handlers) as DOMAttributes<HTMLElement>;
}

/** Marks the card while more of its body waits below: only then does a small one draw a line over its buttons. */
function useMoreBelow(card: RefObject<HTMLElement | null>, body: RefObject<HTMLElement | null>, form: boolean): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: a card that becomes a form is another element
  useLayoutEffect(() => {
    const box = body.current;
    if (!box || typeof ResizeObserver === 'undefined') return undefined;
    const measure = () => card.current?.toggleAttribute('data-more', box.scrollHeight > box.clientHeight + 1);
    measure();
    const resized = new ResizeObserver(measure);
    resized.observe(box);
    for (const part of Array.from(box.children)) resized.observe(part);
    return () => resized.disconnect();
  }, [card, body, form]);
}

/** The buttons that close a popup, on `Dialog` and on a card with a frame of its own: `left` (Delete, a word on the thing)
 *  at the start, the answers at the end, Cancel first and the main one last. Each is as wide as its words, on a phone as
 *  wide as the others. */
export function DialogFoot({ left, children }: { left?: ReactNode; children: ReactNode }) {
  return (
    <footer className="mx-dialog-foot">
      {left}
      <div className="mx-dialog-answers">{children}</div>
    </footer>
  );
}

/** THE frame of every popup but Settings: title, close button, footer, focus, Escape, scrim and the phone's page. A
 *  screen gives words and fields; sizes, places and keys are decided here. */
export function Dialog({
  size,
  title,
  hint,
  icon,
  badge,
  tools,
  rail,
  onClose,
  closeLabel,
  locked: held,
  mustAnswer = false,
  text,
  children,
  flush = false,
  tall = false,
  poster = false,
  follows = false,
  leaving = false,
  onGone,
  main,
  cancel,
  onSubmit,
  del,
  left,
  notice,
  error,
  pane: anchor,
  opener: given,
  ...marks
}: DialogProps) {
  const locked = held ?? Boolean(main?.busy);
  const id = useId();
  const layer = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [pressed] = useState(() => (typeof document === 'undefined' ? null : document.activeElement));
  const opener = useRef(given ?? pressed);
  const [pane] = useState(() =>
    isPhoneSurfaceMarked() ? null : (anchor?.current?.closest<HTMLElement>('.pane-cell') ?? null)
  );
  const [asking, setAsking] = useState(del?.asking ?? false);
  const phone = usePhoneSurfaceMarked();
  const fill = phone && size !== 'question' && !poster;
  const close = () => {
    if (!locked && !leaving) onClose();
  };

  useMobileBack(!leaving, () => {
    close();
    return !locked;
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: what opened it is asked once, as it opens
  useLayoutEffect(() => {
    if (!pane && layer.current) standAbove(layer.current, [pressed, given]);
  }, []);
  useEffect(() => (pane || leaving ? undefined : acquireTitleBarDim()), [pane, leaving]);
  useLayoutEffect(() => (pane && layer.current ? centreOnPaneSurface(pane, layer.current) : undefined), [pane]);
  useLayoutEffect(() => (fill ? coverConversation(layer.current) : undefined), [fill]);
  useMoreBelow(card, body, Boolean(onSubmit));
  const sheet = phone && poster;
  const closeNow = useRef(close);
  closeNow.current = close;
  useEffect(() => (sheet && card.current ? pullAway(card.current, () => closeNow.current()) : undefined), [sheet]);
  // Asked before any popover hears the key: one that closes on it first still had it.
  const popup = useRef(false);
  const answer = (event: globalThis.KeyboardEvent) => {
    const frame = card.current;
    if (frame && event.key === 'Tab') trapTab(event, frame, controlsOf(frame));
    if (event.key !== 'Escape' || isImeKey(event) || popup.current) return;
    event.stopPropagation();
    if (event.defaultPrevented) return;
    event.preventDefault();
    close();
  };
  const answerNow = useRef(answer);
  answerNow.current = answer;
  const letGo = useRef<(() => void) | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the page behind and the focus are taken once, as it opens
  useEffect(() => {
    const root = layer.current;
    const frame = card.current;
    if (!root || !frame) return undefined;
    const release = openModal(root, pane ?? undefined);
    // It took the place of another dialog, which has just given the focus back.
    if (!opener.current?.isConnected && !frame.contains(document.activeElement))
      opener.current = document.activeElement;
    if (!frame.contains(document.activeElement)) {
      const typed = isPhoneSurfaceMarked() ? [] : (body.current?.querySelectorAll<HTMLElement>(TYPED) ?? []);
      const field = Array.from(typed).find((control) => isTabbableControl(control, frame));
      const first = (size === 'question' || mustAnswer) && frame.querySelector<HTMLElement>('[data-first]');
      (field ?? (first || frame)).focus();
    }
    const ask = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') popup.current = popupOpen(card.current);
    };
    // A press on what is no control leaves the focus on the page, where the layer hears no key.
    const onPageKey = (event: globalThis.KeyboardEvent) => {
      if (event.target === document.body && !event.defaultPrevented && isTopModal(root)) answerNow.current(event);
    };
    window.addEventListener('keydown', ask, true);
    document.addEventListener('keydown', onPageKey);
    letGo.current = () => {
      letGo.current = null;
      window.removeEventListener('keydown', ask, true);
      document.removeEventListener('keydown', onPageKey);
      release();
      if (!follows) refocusAfterModal(opener.current);
    };
    return () => letGo.current?.();
  }, []);
  const goneNow = useRef(onGone);
  goneNow.current = onGone;
  useEffect(() => {
    if (!leaving) return undefined;
    letGo.current?.();
    const gone = setTimeout(() => goneNow.current?.(), reducedMotion() ? 0 : LEAVES_MS);
    return () => clearTimeout(gone);
  }, [leaving]);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    // React hands on the keys of a menu opened from the card, too: those are not its own.
    if (layer.current?.contains(event.target as Node)) answer(event.nativeEvent);
  };

  const question = size === 'question';
  const cancelLabel = cancel ?? (main && t('Cancel'));
  const cancelFirst = Boolean(cancelLabel) && (main?.danger || main?.interrupts || mustAnswer);
  const closeButton = (
    <button
      type="button"
      className="mx-dialog-close"
      aria-label={closeLabel ?? t('Close')}
      data-settings-nested-close
      disabled={locked}
      onClick={close}
    >
      {fill ? <ArrowLeft size={22} aria-hidden="true" /> : <X size={16} aria-hidden="true" />}
    </button>
  );
  const Card = onSubmit ? 'form' : 'section';
  const frame = (
    <div
      ref={layer}
      className={pane ? 'pane-dialog-layer mx-dialog-room' : 'mx-dialog-layer mx-dialog-room'}
      data-fill={fill ? '' : undefined}
      data-poster={poster ? '' : undefined}
      data-follows={follows ? '' : undefined}
      data-leaving={leaving ? '' : undefined}
      inert={leaving}
      {...sealed({ ...(mustAnswer ? {} : scrimDismiss(close)), onKeyDown })}
    >
      <Card
        {...marks}
        ref={card as RefObject<HTMLFormElement | null>}
        className={classes(
          'mx-dialog-card',
          `is-${size}`,
          tall && 'is-tall',
          poster && 'is-poster',
          Boolean(rail) && !fill && 'has-rail'
        )}
        role={question || mustAnswer ? 'alertdialog' : 'dialog'}
        aria-modal={pane ? undefined : 'true'}
        aria-labelledby={`${id}-title`}
        aria-describedby={text ? `${id}-text` : undefined}
        tabIndex={-1}
        data-settings-nested-dialog="own-keys"
        onSubmit={
          onSubmit &&
          ((event: FormEvent<HTMLElement>) => {
            // React hands on the submit of a form in a popup opened from this one, too.
            if (event.target !== event.currentTarget) return;
            event.preventDefault();
            if (!locked && !main?.disabled && !main?.busy) onSubmit(event.currentTarget as HTMLFormElement);
          })
        }
      >
        {rail && !fill && <aside className="mx-dialog-rail">{rail}</aside>}
        <header className="mx-dialog-head">
          {fill && closeButton}
          <div className="mx-dialog-name">
            {icon && (
              <span className="mx-dialog-icon" aria-hidden="true">
                {icon}
              </span>
            )}
            <h2 id={`${id}-title`}>
              {hint ? (
                <button type="button" aria-description={hint} data-tooltip={hint} data-tooltip-press="">
                  {title}
                </button>
              ) : (
                title
              )}
            </h2>
            {badge}
          </div>
          {tools && <div className="mx-dialog-tools">{tools}</div>}
          {!fill && !mustAnswer && closeButton}
        </header>
        <div ref={body} className={classes('mx-dialog-main', (flush || poster) && 'is-flush')}>
          {flush || poster ? (
            children
          ) : (
            <div className="mx-dialog-content">
              {text && (
                <p id={`${id}-text`} className="mx-dialog-text">
                  {text}
                </p>
              )}
              {children}
            </div>
          )}
        </div>
        {(notice || error) && (
          <div className="mx-dialog-notes">
            {notice}
            {error && <ErrorNotice {...screenNoticeProps(error)} />}
          </div>
        )}
        {(main || cancelLabel || del || left) && (
          <DialogFoot
            left={
              <>
                {del && (
                  <Button variant="quiet-danger" disabled={locked || del.disabled} onClick={() => setAsking(true)}>
                    {t('Delete')}
                  </Button>
                )}
                {left}
              </>
            }
          >
            {cancelLabel && (
              <Button variant="quiet" disabled={locked} data-first={cancelFirst ? '' : undefined} onClick={close}>
                {cancelLabel}
              </Button>
            )}
            {main && (
              <Button
                variant={main.danger ? 'danger' : 'primary'}
                type={main.onClick ? 'button' : 'submit'}
                busy={main.busy}
                disabled={main.disabled || locked}
                data-first={cancelFirst ? undefined : ''}
                onClick={main.onClick}
              >
                {main.label}
              </Button>
            )}
          </DialogFoot>
        )}
      </Card>
      {del && asking && (
        <Dialog
          size="question"
          title={del.title}
          text={del.text}
          pane={layer}
          onClose={() => setAsking(false)}
          main={{
            label: t('Delete'),
            danger: true,
            onClick: () => {
              setAsking(false);
              del.onDelete();
            },
          }}
        />
      )}
    </div>
  );
  return createPortal(frame, pane ?? document.body);
}
