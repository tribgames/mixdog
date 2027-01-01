import { ArrowLeft, ArrowRight, ArrowUp, ExternalLink, Globe, Keyboard, RotateCw, X } from 'lucide-react';
import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type Dispatch,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  type SetStateAction,
  type SyntheticEvent,
} from 'react';

import { BROWSER_INPUT_FOCUS_MOVED, BROWSER_TYPING_LOST } from '../shared/browser-input-policy';
import type { DesktopBrowserTab, DesktopRemoteBrowserControl } from '../shared/contract';
import type { DesktopRemoteBrowserFocusedField } from '../shared/contract-browser';
import type { useHistorySuggestions } from './browser-pane-hooks';
import { BrowserTabStrip } from './BrowserTabStrip';
import { type BrowserTakeoverRequest, finishBrowserTakeover, returnFromBrowser } from './browser-takeover-input';
import { BrowserZoomPill } from './BrowserZoomPill';
import { emptyStateHost } from './empty-state-host';
import { ErrorNotice, WordedError } from './ErrorNotice';
import { t } from './i18n';
import { DockHeaderRow, DockOverflowMenu, type DockAction } from './pane-dock-chrome';
import { ProgressSpinner } from './ProgressSpinner';
import type { RemoteZoom } from './remote-browser-view';
import type { createPhoneTouchController } from './remote-browser-touch';
import { SEND_BAR_SENTINEL } from './remote-send-bar';
import { REMOTE_WEBRTC_REJECTED_MESSAGE } from './remote-webrtc-viewer';
import { type PageTypingField, type useBrowserPageInput, usePageWheel } from './use-browser-page-input';
import type { StreamFrameMeta } from './use-remote-browser-stream';
import { useTypingLine } from './use-typing-line';
import { useZoomBarVisible } from './zoom-bar-pref';

export type TouchDot = { x: number; y: number; size?: number; key: number };

/** The gestures the picture's touch surface takes, on either controller. */
export type RemoteTouch = Pick<
  ReturnType<typeof createPhoneTouchController>,
  'down' | 'move' | 'up' | 'cancel' | 'contacts' | 'dispose'
>;

/** Phone row 1 is the PC browser dock's header row: tab strip, system-browser open, ⋯, close. */
export function RemotePhoneHeader({
  streamId,
  frame,
  externalUrl,
  stripTabs,
  moreActions,
  selectTab,
  closeDockTab,
  createStripTab,
  closeDock,
}: {
  closeDock(): void;
  streamId: string;
  frame: StreamFrameMeta | null;
  externalUrl: string;
  stripTabs: DesktopBrowserTab[];
  moreActions: DockAction[];
  selectTab(id: string): void;
  closeDockTab(id: string): Promise<void>;
  createStripTab: (() => Promise<void>) | undefined;
}) {
  // PC always shows the page's tab pill (a blank tab when empty); a host that lists no tabs still gets one.
  const currentTab: DesktopBrowserTab[] = [
    {
      id: streamId,
      title: frame?.title || externalUrl || t('New tab'),
      url: externalUrl,
      active: true,
      loading: Boolean(frame?.loading),
      kind: 'page',
    },
  ];
  return (
    <DockHeaderRow
      onClose={closeDock}
      actions={moreActions}
      external={{
        label: t('Open in system browser'),
        onOpen: externalUrl ? () => void window.mixdogDesktop?.openExternal(externalUrl) : undefined,
      }}
      left={
        <BrowserTabStrip
          tabs={stripTabs.length ? stripTabs : currentTab}
          onSelect={async (id) => selectTab(id)}
          onClose={closeDockTab}
          onCreate={createStripTab}
        />
      }
    />
  );
}

export function RemoteAddressForm({
  addressRef,
  addressFocused,
  address,
  setAddress,
  setAddressHasFocus,
  newTab,
  setNewTab,
  externalUrl,
  historySuggestions,
  go,
}: {
  addressRef: RefObject<HTMLInputElement | null>;
  addressFocused: RefObject<boolean>;
  address: string;
  setAddress(address: string): void;
  setAddressHasFocus(focused: boolean): void;
  newTab: boolean;
  setNewTab(newTab: boolean): void;
  externalUrl: string;
  historySuggestions: ReturnType<typeof useHistorySuggestions>['historySuggestions'];
  go(raw: string): void;
}) {
  const submitAddress = (event: FormEvent) => {
    event.preventDefault();
    leaveFor(address);
  };
  // The field gives up the focus, and with it the phone its keyboard; before the page goes, as leaving the field puts the
  // address of the page shown back into it.
  const leaveFor = (raw: string) => {
    addressRef.current?.blur();
    go(raw);
  };
  return (
    <form className="browser-pane-address-form" onSubmit={submitAddress}>
      <input
        ref={addressRef}
        className="browser-pane-address"
        type="text"
        value={address}
        spellCheck={false}
        placeholder={newTab ? t('Address for new tab') : t('Search or enter address')}
        aria-label={t('Address bar')}
        onChange={(event) => setAddress(event.target.value)}
        onFocus={(event) => {
          addressFocused.current = true;
          setAddressHasFocus(true);
          event.target.select();
        }}
        onBlur={() => {
          addressFocused.current = false;
          setAddressHasFocus(false);
          setNewTab(false);
          if (externalUrl) setAddress(externalUrl);
        }}
      />
      {historySuggestions.length > 0 && (
        <div className="browser-pane-history-suggestions">
          {historySuggestions.map((entry) => (
            <button
              type="button"
              key={entry.url}
              onMouseDown={(event) => {
                event.preventDefault();
                leaveFor(entry.url);
              }}
            >
              <span>{entry.title || entry.url}</span>
              <code>{entry.url}</code>
            </button>
          ))}
        </div>
      )}
    </form>
  );
}

export function RemoteNavButtons({
  frame,
  iconSize,
  control,
}: {
  frame: Pick<StreamFrameMeta, 'canGoBack' | 'canGoForward' | 'loading'> | null;
  iconSize: number;
  control(next: DesktopRemoteBrowserControl): Promise<void>;
}) {
  return (
    <>
      <button
        type="button"
        className="browser-pane-nav-button"
        disabled={!frame?.canGoBack}
        onClick={() => void control({ type: 'back' })}
        aria-label={t('Back')}
        data-tooltip={t('Back')}
      >
        <ArrowLeft size={iconSize} />
      </button>
      <button
        type="button"
        className="browser-pane-nav-button"
        disabled={!frame?.canGoForward}
        onClick={() => void control({ type: 'forward' })}
        aria-label={t('Forward')}
        data-tooltip={t('Forward')}
      >
        <ArrowRight size={iconSize} />
      </button>
      <button
        type="button"
        className="browser-pane-nav-button"
        onClick={() => void control({ type: frame?.loading ? 'stop' : 'reload' })}
        aria-label={frame?.loading ? t('Stop loading') : t('Reload')}
        data-tooltip={frame?.loading ? t('Stop loading') : t('Reload')}
      >
        {frame?.loading ? <X size={iconSize} /> : <RotateCw size={iconSize} />}
      </button>
    </>
  );
}

/** The non-phone toolbar's end: keyboard toggle, external open, and ⋯. */
export function RemoteToolbarActions({
  api,
  keyboardOpen,
  setKeyboardOpen,
  narrow,
  externalUrl,
  moreActions,
}: {
  api: typeof window.mixdogDesktop;
  keyboardOpen: boolean;
  setKeyboardOpen: Dispatch<SetStateAction<boolean>>;
  narrow: boolean;
  externalUrl: string;
  moreActions: DockAction[];
}) {
  return (
    <>
      <button
        type="button"
        className={`browser-pane-nav-button browser-remote-keyboard-button${keyboardOpen ? ' is-active' : ''}`}
        onClick={() => setKeyboardOpen((open) => !open)}
        aria-pressed={keyboardOpen}
        aria-label={t('Type on page')}
        data-tooltip={t('Type on page')}
      >
        <Keyboard size={16} />
      </button>
      {!narrow && (
        <button
          type="button"
          className="browser-pane-nav-button"
          disabled={!externalUrl}
          onClick={() => {
            if (externalUrl) void api?.openExternal(externalUrl);
          }}
          aria-label={t('Open in system browser')}
          data-tooltip={t('Open in system browser')}
        >
          <ExternalLink size={16} />
        </button>
      )}
      {moreActions.length > 0 && <DockOverflowMenu items={moreActions} />}
    </>
  );
}

type PageInput = ReturnType<typeof useBrowserPageInput>;

/** One persistent line: the visible phone keyboard bar when open, otherwise an
 *  invisible focus target for desktop key/IME/paste. */
export function RemoteKeyboardBar({
  keyboardRef,
  secretFieldRef,
  documentId,
  field,
  active,
  open,
  phone,
  onClose,
  onSend,
  onLost,
  input,
}: {
  keyboardRef: RefObject<PageTypingField | null>;
  /** Set to the page field a secret is typed for (use-typing-line.ts). */
  secretFieldRef: RefObject<string | null | undefined>;
  /** The page's document. */
  documentId: string;
  /** Its focused field; absent when the PC does not tell. */
  field: DesktopRemoteBrowserFocusedField | undefined;
  /** The view is open. */
  active: boolean;
  open: boolean;
  phone: boolean;
  onClose(): void;
  /** Send: a running composition is committed, then the bar's whole text goes
   *  to the page in one piece, followed by an Enter key (only the Enter when
   *  the bar is empty). */
  onSend(): void;
  /** Text was forgotten unsent. */
  onLost(): void;
  input: PageInput;
}) {
  const { plainShown, secretShown, plainRef, secretRef } = useTypingLine({
    keyboardRef,
    secretFieldRef,
    documentId,
    field,
    active,
    input,
    lost: onLost,
  });
  /** The line just left still tells of its focus and composition ending: none of it is typing. */
  const own =
    <Event extends SyntheticEvent<PageTypingField>>(handler: (event: Event) => void) =>
    (event: Event) => {
      if (event.currentTarget === keyboardRef.current) handler(event);
      else event.currentTarget.value = '';
    };
  const line = {
    maxLength: 2_000,
    inputMode: 'text',
    autoComplete: 'off',
    autoCorrect: 'off',
    autoCapitalize: 'none',
    spellCheck: false,
    'aria-label': t('Type on page'),
    placeholder: t('Type into selected page element'),
    onKeyDown: own(input.onKeyDown),
    onKeyUp: own(input.onKeyUp),
    onInput: own(input.onInput),
    onPaste: own(input.onPaste),
    onFocus: own(input.onFocus),
    onBlur: own(input.onBlur),
    onCompositionStart: own(input.onCompositionStart),
    onCompositionUpdate: own(input.onCompositionUpdate),
    onCompositionEnd: own(input.onCompositionEnd),
  } as const;
  return (
    <div className={`browser-remote-keyboard${phone ? ' is-composer' : ''}`} data-open={open ? 'true' : 'false'}>
      <textarea {...line} ref={plainRef} rows={1} hidden={!plainShown} />
      {secretShown && (
        // Invalid while it holds the bar's own character alone, whose dot is then not drawn.
        <input {...line} ref={secretRef} type="password" pattern={`.*[^${SEND_BAR_SENTINEL}].*`} aria-invalid={false} />
      )}
      {phone ? (
        <button
          type="button"
          className="send-button"
          aria-label={t('Send')}
          onMouseDown={(event) => event.preventDefault()}
          onClick={onSend}
        >
          <ArrowUp size={16} />
        </button>
      ) : (
        <button type="button" onClick={onClose} aria-label={t('Close')}>
          <X size={16} />
        </button>
      )}
    </div>
  );
}

/** Under the page while it is handed over: the user finishes the request from
 *  here, without going back to its card. */
export function RemoteTakeoverRow({ request }: { request: BrowserTakeoverRequest }) {
  const [answer, setAnswer] = useState<'none' | 'sending' | 'failed' | 'taken'>('none');
  if (answer === 'taken') return null;
  const finish = () => {
    if (request.value) return returnFromBrowser(request.viewer, true);
    setAnswer('sending');
    finishBrowserTakeover(request).then(
      (taken) => setAnswer(taken ? 'taken' : 'failed'),
      () => setAnswer('failed')
    );
  };
  const words = request.step ? t("Press Done once you've finished") : t("Press Done once you're signed in");
  return (
    <div className="browser-remote-takeover" aria-busy={answer === 'sending' || undefined}>
      <span className="browser-remote-takeover-icon" aria-hidden="true">
        {request.favicon ? <img src={request.favicon} alt="" draggable={false} /> : <Globe strokeWidth={1.5} />}
      </span>
      <p aria-live="polite" data-failed={answer === 'failed' || undefined}>
        {answer === 'failed' ? t('This decision could not be saved. Please try again.') : words}
      </p>
      <button
        type="button"
        disabled={answer === 'sending' || request.stopping}
        // The soft keyboard stays: closing it would move the button from under the finger.
        onMouseDown={(event) => event.preventDefault()}
        onClick={finish}
      >
        {t('Done')}
      </button>
    </div>
  );
}

/** Reads every contact of a touch gesture from its touch lists. */
function useTouchContactReader(contentRef: RefObject<HTMLDivElement | null>, touch: RemoteTouch) {
  // iOS WebKit takes a touch on the frame for its own scroll or zoom despite
  // `touch-action: none`; React registers touch listeners passive, so they are
  // bound here to cancel it. A touch list carries every contact, a pointer event one.
  const touchRef = useRef(touch);
  touchRef.current = touch;
  useEffect(() => {
    const content = contentRef.current;
    if (!content) return undefined;
    const hold = (event: TouchEvent) => {
      if (event.target === content && event.cancelable) event.preventDefault();
    };
    const moved = (event: TouchEvent) => {
      hold(event);
      const points = Array.from(event.touches)
        .filter((contact) => content.contains(contact.target as Node))
        .map((contact) => ({ x: contact.clientX, y: contact.clientY }));
      touchRef.current.contacts(points);
    };
    // touchstart too: a gesture whose touch lists arrive is known before its
    // first move, so its motion never rides the pointer-only fallback.
    content.addEventListener('touchstart', moved, { passive: false });
    content.addEventListener('touchmove', moved, { passive: false });
    return () => {
      content.removeEventListener('touchstart', moved);
      content.removeEventListener('touchmove', moved);
    };
  }, [contentRef]);
}

/** The streamed frame: mouse input goes to the page as is, touch through the
 *  touch controller; connection and action failures show over it. */
export function RemoteBrowserContent({
  contentRef,
  imageRef,
  input,
  touch,
  touchLost,
  imageUrl,
  title,
  pictureStyle,
  zoom,
  failure,
  actionFailure,
  setActionFailure,
  touchDot,
  zoomPill,
  videoRef,
  showsVideo,
  covered,
  behind,
  finishComposition,
}: {
  /** A page the phone draws itself stands over the picture. */
  behind: boolean;
  videoRef: RefObject<HTMLVideoElement | null>;
  /** The WebRTC video is the picture (the image stays underneath, hidden). */
  showsVideo: boolean;
  /** A take-over waits for its fitted page: the loading state covers the pane. */
  covered: boolean;
  /** A press reaches the page: typing's composition is finished first. */
  finishComposition(): void;
  contentRef: RefObject<HTMLDivElement | null>;
  imageRef: RefObject<HTMLImageElement | null>;
  input: PageInput;
  touch: RemoteTouch;
  /** A touch pointer's capture was lost (its stream may end unseen): absent
   *  where touch keeps no state that a lost stream could leave held. */
  touchLost?(pointerId: number): void;
  imageUrl: string;
  title: string | undefined;
  /** The picture's box and view transform; null: plain fit (no view yet). */
  pictureStyle: CSSProperties | null;
  zoom: RemoteZoom;
  failure: string;
  actionFailure: string;
  setActionFailure(failure: string): void;
  touchDot: TouchDot | null;
  zoomPill: boolean;
}) {
  const zoomBarVisible = useZoomBarVisible();
  // The page did not take what was typed, and it is kept nowhere.
  const actionNotice =
    actionFailure.includes(BROWSER_INPUT_FOCUS_MOVED) ||
    actionFailure === REMOTE_WEBRTC_REJECTED_MESSAGE ||
    actionFailure === BROWSER_TYPING_LOST
      ? new WordedError(t('Input was not sent.'))
      : actionFailure;
  useTouchContactReader(contentRef, touch);
  usePageWheel(contentRef, input.onWheel);
  const pointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== 'touch') {
      finishComposition();
      return input.onPointerDown(event);
    }
    event.preventDefault();
    event.currentTarget.setPointerCapture?.(event.pointerId);
    touch.down(event.pointerId, event.clientX, event.clientY);
  };
  const pointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== 'touch') return input.onPointerMove(event);
    event.preventDefault();
    touch.move(event.pointerId, event.clientX, event.clientY);
  };
  const pointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== 'touch') return input.onPointerUp(event);
    event.preventDefault();
    touch.up(event.pointerId, event.clientX, event.clientY);
  };
  const pointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType !== 'touch') return input.onPointerCancel();
    touch.cancel(event.pointerId);
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: remote-page touch/pointer surface; keyboard input goes through the dedicated textarea.
    <div
      ref={contentRef}
      className="browser-pane-content browser-remote-content"
      inert={behind || undefined}
      onPointerDown={pointerDown}
      onPointerMove={pointerMove}
      onPointerUp={pointerUp}
      onPointerCancel={pointerCancel}
      onLostPointerCapture={(event) => {
        if (event.pointerType !== 'touch') input.onPointerCancel();
        else touchLost?.(event.pointerId);
      }}
      onContextMenu={(event) => event.preventDefault()}
    >
      {imageUrl && (
        <img
          ref={imageRef}
          src={imageUrl}
          draggable={false}
          style={{ ...pictureStyle, ...(showsVideo ? { visibility: 'hidden' } : {}) }}
          alt={title || 'Browser Use'}
        />
      )}
      {/* The WebRTC picture: decoding (and reporting frames) under the JPEG
          view until it is promoted, then the picture itself at its decoded
          resolution. */}
      <video
        ref={videoRef}
        className="browser-remote-video"
        muted
        playsInline
        autoPlay
        disablePictureInPicture
        aria-hidden={showsVideo ? undefined : true}
        style={{
          position: 'absolute',
          inset: 0,
          width: '100%',
          height: '100%',
          objectFit: 'contain',
          pointerEvents: 'none',
          opacity: showsVideo ? 1 : 0,
          ...pictureStyle,
        }}
      />
      {(covered || (!imageUrl && !showsVideo)) && (
        <div className="browser-remote-empty mx-empty-state mx-empty-state-cover" ref={emptyStateHost}>
          {failure ? (
            <ErrorNotice error={failure} title={t('Could not connect to browser screen')} role="status" />
          ) : (
            <>
              <ProgressSpinner size={24} />
              <span>{t('Connecting to desktop Browser Use…')}</span>
            </>
          )}
        </div>
      )}
      {(actionFailure || (failure && imageUrl)) && (
        <div className="browser-remote-status">
          <ErrorNotice
            errors={[imageUrl ? failure : '', actionNotice]}
            role="status"
            onDismiss={actionFailure ? () => setActionFailure('') : undefined}
          />
        </div>
      )}
      {touchDot && (
        <span
          key={touchDot.key}
          className="browser-remote-touch-dot"
          style={
            touchDot.size === undefined
              ? { left: touchDot.x, top: touchDot.y }
              : {
                  left: touchDot.x,
                  top: touchDot.y,
                  width: touchDot.size,
                  height: touchDot.size,
                  margin: -touchDot.size / 2,
                }
          }
          aria-hidden="true"
        />
      )}
      {zoomPill && zoomBarVisible && imageUrl && <BrowserZoomPill level={zoom.level} onChange={zoom.set} />}
    </div>
  );
}
