import { ArrowLeft, X } from 'lucide-react';
import {
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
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
import { useMobileBack } from '../mobile-back';
import { isPhoneSurfaceMarked, usePhoneSurfaceMarked } from '../mobile-surface';
import { centreOnPaneSurface } from '../pane-dialog-room';
import { isImeKey } from '../question-card-keys';
import { scrimDismiss } from '../scrim-dismiss';
import {
  FOCUSABLE_SELECTOR,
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

interface DialogProps {
  size: DialogSize;
  title: string;
  /** Beside the title: a face, a `Chip`. */
  badge?: ReactNode;
  /** `large` only: its pages, a `Segmented`. On a phone they take the title's place. */
  tabs?: ReactNode;
  /** At the other end of the title's line, before the close button. */
  tools?: ReactNode;
  /** `large` only: the 240 px beside the page. A phone leaves it out: its choice needs another place there. */
  rail?: ReactNode;
  /** The close button, Escape, a press beside the card and a phone's back. */
  onClose(): void;
  /** The close button's name where "Close" says too little. */
  closeLabel?: string;
  /** Nothing closes it while its work runs. */
  locked?: boolean;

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

  /** The button at the end. Without an `onClick` it submits the form. */
  main?: { label: string; onClick?(): void; disabled?: boolean; busy?: boolean; danger?: boolean };
  /** Cancel stands before `main`. Another name for it ("Later"), which stands without a `main` too; false leaves it out
   *  (a notice with one button). */
  cancel?: string | false;
  /** With it the card is a form, and Enter in a field submits it. */
  onSubmit?(form: HTMLFormElement): void;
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
}

const FIELDS = 'input:not(:disabled, [type="hidden"], [type="checkbox"], [type="radio"]), textarea:not(:disabled)';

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

/** THE frame of every popup but Settings: title, close button, footer, focus, Escape, scrim and the phone's page. A
 *  screen gives words and fields; sizes, places and keys are decided here. */
export function Dialog({
  size,
  title,
  badge,
  tabs,
  tools,
  rail,
  onClose,
  closeLabel,
  locked = false,
  text,
  children,
  flush = false,
  tall = false,
  poster = false,
  follows = false,
  main,
  cancel,
  onSubmit,
  del,
  left,
  notice,
  error,
  pane: anchor,
}: DialogProps) {
  const id = useId();
  const layer = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [opener] = useState(() => (typeof document === 'undefined' ? null : document.activeElement));
  const [pane] = useState(() =>
    isPhoneSurfaceMarked() ? null : (anchor?.current?.closest<HTMLElement>('.pane-cell') ?? null)
  );
  const [asking, setAsking] = useState(del?.asking ?? false);
  const phone = usePhoneSurfaceMarked();
  const fill = phone && size !== 'question' && !poster;
  const close = () => {
    if (!locked) onClose();
  };
  const closeNow = useRef(close);
  closeNow.current = close;

  useMobileBack(true, () => {
    close();
    return !locked;
  });
  useEffect(() => (pane ? undefined : acquireTitleBarDim()), [pane]);
  useLayoutEffect(() => (pane && layer.current ? centreOnPaneSurface(pane, layer.current) : undefined), [pane]);
  useLayoutEffect(() => (fill ? coverConversation(layer.current) : undefined), [fill]);
  useMoreBelow(card, body, Boolean(onSubmit));
  const sheet = phone && poster;
  useEffect(() => (sheet && card.current ? pullAway(card.current, () => closeNow.current()) : undefined), [sheet]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the page behind and the focus are taken once, as it opens
  useEffect(() => {
    const root = layer.current;
    const release = root && !pane ? openModal(root) : undefined;
    const frame = card.current;
    if (frame && !frame.contains(document.activeElement)) {
      const field = isPhoneSurfaceMarked() ? null : body.current?.querySelector<HTMLElement>(FIELDS);
      const answer = size === 'question' && frame.querySelector<HTMLElement>('[data-first]');
      (field ?? (answer || frame)).focus();
    }
    // A press on what is no control leaves the focus on the page, where the layer hears no key.
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.target !== document.body || event.defaultPrevented || !root || !isTopModal(root)) return;
      if (event.key !== 'Escape' || isImeKey(event)) return;
      event.preventDefault();
      closeNow.current();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      release?.();
      if (!follows) refocusAfterModal(opener);
    };
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const frame = card.current;
    // React hands on the keys of what the dialog opened over itself: those are not its own.
    if (!frame || !layer.current?.contains(event.target as Node)) return;
    if (event.key === 'Tab') {
      trapTab(event.nativeEvent, frame, Array.from(frame.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)));
      return;
    }
    if (event.key !== 'Escape' || isImeKey(event.nativeEvent) || portaledMenuOpen(frame)) return;
    event.stopPropagation();
    if (event.defaultPrevented) return;
    event.preventDefault();
    close();
  };

  const question = size === 'question';
  const cancelLabel = cancel ?? (main && t('Cancel'));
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
    // biome-ignore lint/a11y/noStaticElementInteractions: the scrim; Escape and a press beside the card close the dialog
    <div
      ref={layer}
      className={pane ? 'pane-dialog-layer mx-dialog-room' : 'mx-dialog-layer mx-dialog-room'}
      data-fill={fill ? '' : undefined}
      data-poster={poster ? '' : undefined}
      data-follows={follows ? '' : undefined}
      {...scrimDismiss(close)}
      onKeyDown={onKeyDown}
    >
      <Card
        ref={card as RefObject<HTMLFormElement | null>}
        className={classes(
          'mx-dialog-card',
          `is-${size}`,
          tall && 'is-tall',
          poster && 'is-poster',
          Boolean(rail) && !fill && 'has-rail'
        )}
        role={question ? 'alertdialog' : 'dialog'}
        aria-modal={pane ? undefined : 'true'}
        aria-labelledby={`${id}-title`}
        aria-describedby={text ? `${id}-text` : undefined}
        tabIndex={-1}
        data-settings-nested-dialog=""
        onSubmit={
          onSubmit &&
          ((event: FormEvent<HTMLElement>) => {
            // React hands on the submit of a form in a dialog opened over this one.
            if (event.target !== event.currentTarget) return;
            event.preventDefault();
            if (!locked && !main?.disabled && !main?.busy) onSubmit(event.currentTarget as HTMLFormElement);
          })
        }
      >
        {rail && !fill && <aside className="mx-dialog-rail">{rail}</aside>}
        <header className="mx-dialog-head">
          {fill && closeButton}
          <div className={classes('mx-dialog-name', Boolean(tabs) && 'has-tabs')}>
            <h2 id={`${id}-title`}>{title}</h2>
            {badge}
            {tabs}
          </div>
          {tools && <div className="mx-dialog-tools">{tools}</div>}
          {!fill && closeButton}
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
          <footer className="mx-dialog-foot">
            {del && (
              <Button variant="quiet-danger" disabled={locked || del.disabled} onClick={() => setAsking(true)}>
                {t('Delete')}
              </Button>
            )}
            {left}
            <span className="mx-dialog-gap" />
            {cancelLabel && (
              <Button variant="quiet" disabled={locked} data-first={main?.danger ? '' : undefined} onClick={close}>
                {cancelLabel}
              </Button>
            )}
            {main && (
              <Button
                variant={main.danger ? 'danger' : 'primary'}
                type={main.onClick ? 'button' : 'submit'}
                busy={main.busy}
                disabled={main.disabled}
                data-first={main.danger && cancelLabel ? undefined : ''}
                onClick={main.onClick}
              >
                {main.label}
              </Button>
            )}
          </footer>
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
