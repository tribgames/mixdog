import { forwardRef, useEffect, useId, useImperativeHandle, useMemo, useRef, useState } from 'react';
import { createBrowserPageClient, type BrowserPageElement } from './browser-page-client';
import { useBrowserPageInput, usePageWheel } from './use-browser-page-input';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { reportBrowserPanelShown } from './browser-panel-presence';
import { t } from './i18n';
import { copyTextToClipboard } from './text-format';
import type { DesktopBrowserPageFrame } from '../shared/contract';
import { browserInputNotice } from '../shared/browser-input-policy';
import { browserCaptureTransient, browserPageTransition } from './browser-page-recovery';
import { createBrowserDisplayHealth } from './browser-display-health';
import { createBrowserPresentationLoop } from './browser-presentation-loop';
import { createBrowserPixelPresentation } from './browser-pixel-presentation';
import { BrowserPageList } from './BrowserPageList';
import { presentPageNatively } from './native-page-presentation';
import { BrowserPagePrompts } from './BrowserPagePrompts';
import { Button } from './ui/primitives';
import './desktop/browser-isolated-view.css';

/** Metadata cadence while the page draws itself natively. */
const NATIVE_METADATA_INTERVAL_MS = 100;
/** Visibility and timers for the presentation loops. */
const WINDOW_CLOCK = {
  visible: () => document.visibilityState !== 'hidden',
  now: () => performance.now(),
  schedule: (callback: () => void, delay: number) => window.setTimeout(callback, delay),
  cancel: (handle: unknown) => window.clearTimeout(handle as number),
};
/** Each activation's id in the panel reports to the host (panel-fold). */
let nextPaneActivation = 0;

/** Pixel display: guest events have no DOM path to the shell. When the host
 * presents pages natively (and `native` allows it), the page's own view is
 * shown over this surface instead, falling back to pixels whenever the shell
 * draws anything over it. */
export const IsolatedBrowserView = forwardRef<
  BrowserPageElement,
  {
    sessionId: string;
    active: boolean;
    className?: string;
    native?: boolean;
  }
>(function IsolatedBrowserView({ sessionId, active, className, native = false }, ref) {
  const element = useRef<HTMLDivElement | null>(null);
  const surface = useRef<HTMLDivElement | null>(null);
  const cover = useRef<HTMLDivElement | null>(null);
  const [nativeShown, setNativeShown] = useState(false);
  const nativeShownRef = useRef(false);
  const wakeDisplay = useRef<() => void>(() => {});
  const recheckNative = useRef<() => void>(() => {});
  const giveKeyboard = useRef<() => void>(() => {});
  const image = useRef<HTMLElement | null>(null);
  const pixels = useRef<HTMLDivElement | null>(null);
  const canvasId = useId();
  const keyboard = useRef<HTMLTextAreaElement | null>(null);
  const [frame, setFrame] = useState<DesktopBrowserPageFrame | null>(null);
  const [failure, setFailure] = useState<ScreenNotice>('');
  const [metadataFailure, setMetadataFailure] = useState<ScreenNotice>('');
  const [actionFailure, setActionFailure] = useState<ScreenNotice>('');
  const [unconfirmedText, setUnconfirmedText] = useState('');
  const presentation = useMemo(
    () =>
      createBrowserPixelPresentation({
        container: () => pixels.current,
        image,
        canvasId,
        texture: (id, canvas) => {
          const present = window.mixdogDesktop?.browserPresentTexture;
          if (!present) throw new Error('Browser GPU display is unavailable.');
          present(sessionId, id, canvas);
        },
        textureRetired: () => window.mixdogDesktop?.browserDiscardTexture?.(sessionId, canvasId),
      }),
    [sessionId, canvasId]
  );
  const client = useMemo(
    () =>
      createBrowserPageClient({
        api: window.mixdogDesktop!,
        sessionId,
        canvasId,
        metadataOnly: () => nativeShownRef.current,
        prepare: presentation.prepare,
        update: presentation.update,
        updateMetadata: setFrame,
        failure: (message) => {
          const shown = browserInputNotice(message);
          setActionFailure(shown ? { failed: t("The browser didn't take that input."), error: shown } : '');
        },
        unconfirmedText: setUnconfirmedText,
        // Only a new deliberate input, begun after the failure, proves recovery.
        recovered: () => setActionFailure(''),
      }),
    [sessionId, presentation, canvasId]
  );
  useImperativeHandle(ref, () => {
    const node = element.current as BrowserPageElement;
    client.bind(node, () => {
      keyboard.current?.focus({ preventScroll: true });
      giveKeyboard.current();
    });
    return node;
  }, [client]);
  useEffect(() => {
    client.activate();
    return () => {
      client.dispose();
      window.mixdogDesktop?.browserDiscardTexture?.(sessionId, canvasId);
    };
  }, [client, sessionId, canvasId]);
  const input = useBrowserPageInput(client, image, keyboard);
  usePageWheel(surface, input.onWheel);

  useEffect(() => {
    if (!active) return undefined;
    const pane = String(++nextPaneActivation);
    reportBrowserPanelShown(sessionId, true, pane);
    return () => reportBrowserPanelShown(sessionId, false, pane);
  }, [active, sessionId]);

  useEffect(() => {
    if (!active) return undefined;
    const health = createBrowserDisplayHealth();
    let stopped = false;
    const loop = createBrowserPresentationLoop({
      ...WINDOW_CLOCK,
      interval: () => NATIVE_METADATA_INTERVAL_MS,
      async read() {
        await client.pollMetadata();
        if (!stopped) {
          health.recovered();
          setMetadataFailure('');
        }
      },
      failed(error) {
        if (!stopped) setMetadataFailure(health.failed(error, Date.now(), 'metadata'));
        return 1000;
      },
    });
    document.addEventListener('visibilitychange', loop.wake);
    loop.wake();
    return () => {
      stopped = true;
      loop.stop();
      document.removeEventListener('visibilitychange', loop.wake);
    };
  }, [active, client]);

  useEffect(() => {
    if (!active) return undefined;
    let stopped = false;
    const health = createBrowserDisplayHealth();
    const loop = createBrowserPresentationLoop({
      ...WINDOW_CLOCK,
      interval: () => (nativeShownRef.current ? NATIVE_METADATA_INTERVAL_MS : 1000 / 60),
      async read() {
        await client.poll();
        if (!stopped) {
          health.recovered();
          setFailure('');
        }
      },
      failed(error) {
        const node = element.current;
        setFailure(health.failed(error, Date.now(), `${node?.clientWidth}:${node?.clientHeight}`));
        if (browserCaptureTransient(error)) return 250;
        return browserPageTransition(error, 'capture') ? 1000 / 60 : 1000;
      },
    });
    client.setRefresh(loop.wake);
    wakeDisplay.current = loop.wake;
    const releasePixels = () => {
      client.releasePixels();
      presentation.clear();
    };
    const visibilityChanged = () => {
      if (document.visibilityState === 'hidden') releasePixels();
      loop.wake();
    };
    document.addEventListener('visibilitychange', visibilityChanged);
    loop.wake();
    return () => {
      stopped = true;
      loop.stop();
      client.setRefresh(() => {});
      wakeDisplay.current = () => {};
      document.removeEventListener('visibilitychange', visibilityChanged);
      releasePixels();
    };
  }, [active, client, presentation]);

  // The app's own notices over the page are drawn over its picture.
  const notice = Boolean(failure || metadataFailure || actionFailure || unconfirmedText);
  const nativeAllowed = active && native && !notice;
  const activeNow = useRef(active);
  activeNow.current = active;
  useEffect(() => {
    const present = window.mixdogDesktop?.browserPresentNative;
    const face = surface.current;
    if (!nativeAllowed || !present || !face || !cover.current) return undefined;
    const shown = (next: boolean) => {
      nativeShownRef.current = next;
      setNativeShown(next);
      wakeDisplay.current();
    };
    const presentation = presentPageNatively({
      face,
      cover: cover.current,
      keyboard: () => keyboard.current,
      page: client.metadata,
      present: (rect, placement) => present(sessionId, rect, placement),
      picture: () => client.poll(true),
      shown,
    });
    recheckNative.current = presentation.recheck;
    giveKeyboard.current = presentation.giveKeyboard;
    return () => {
      recheckNative.current = () => {};
      giveKeyboard.current = () => {};
      void presentation.end(() => activeNow.current).catch(() => {});
      shown(false);
    };
  }, [nativeAllowed, client, sessionId]);
  // A new page frame (tab switch, page dialog) can change what may be shown.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new frame is the trigger; the body only calls the latest recheck.
  useEffect(() => recheckNative.current(), [frame]);
  // Shortcuts pressed in the page itself, taken from it by the main process.
  const pressKey = useRef(input.pressKey);
  pressKey.current = input.pressKey;
  useEffect(() => {
    if (!nativeAllowed) return undefined;
    const stop = window.mixdogDesktop?.onBrowserPageKey?.(({ webContentsId, pane, opens, ...key }) => {
      if (client.metadata()?.webContentsId !== webContentsId) return;
      // What opens gives the keyboard back to where it was: here, and so to the page.
      if (opens) keyboard.current?.focus({ preventScroll: true });
      if (pane) pressKey.current(key);
      else
        document.body.dispatchEvent(new window.KeyboardEvent('keydown', { ...key, bubbles: true, cancelable: true }));
    });
    // The shortcut is over, and nothing took the keyboard: the page has it again.
    const ended = ({ ctrlKey, metaKey }: KeyboardEvent) => {
      if (!ctrlKey && !metaKey && document.activeElement === keyboard.current) giveKeyboard.current();
    };
    window.addEventListener('keyup', ended, true);
    return () => {
      stop?.();
      window.removeEventListener('keyup', ended, true);
    };
  }, [nativeAllowed, client]);

  useEffect(() => {
    const node = element.current;
    // A natively presented page is sized by its presentation rectangle.
    if (!active || !frame?.documentId || !node || nativeShown) return undefined;
    let last = '';
    let timer = 0;
    const resize = () => {
      const width = Math.min(3840, Math.max(1, Math.round(node.clientWidth)));
      const height = Math.min(3840, Math.max(1, Math.round(node.clientHeight)));
      presentation.resize(width, height);
      const key = `${width}:${height}`;
      if (width < 2 || height < 2 || key === last) return;
      last = key;
      client.fire({ type: 'resize', width, height });
    };
    const observer = new ResizeObserver(() => {
      presentation.resize(Math.round(node.clientWidth), Math.round(node.clientHeight));
      window.cancelAnimationFrame(timer);
      timer = window.requestAnimationFrame(resize);
    });
    observer.observe(node);
    resize();
    return () => {
      observer.disconnect();
      window.cancelAnimationFrame(timer);
    };
  }, [active, client, presentation, frame?.documentId, nativeShown]);
  return (
    <div ref={element} className={`${className || ''} browser-isolated-view`}>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the pointer surface forwards raw page input; keyboard input goes through the textarea below. */}
      <div
        ref={surface}
        className="browser-isolated-surface"
        onPointerDown={input.onPointerDown}
        onPointerMove={input.onPointerMove}
        onPointerUp={input.onPointerUp}
        onPointerCancel={input.onPointerCancel}
        onLostPointerCapture={input.onPointerCancel}
        onContextMenu={(event) => event.preventDefault()}
      >
        <div className="browser-isolated-pixels" ref={pixels} />
        <textarea
          ref={keyboard}
          className="browser-isolated-input"
          aria-label={t('Type on page')}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          onKeyDown={input.onKeyDown}
          onInput={input.onInput}
          onPaste={input.onPaste}
          onBlur={input.onBlur}
          onCompositionStart={input.onCompositionStart}
          onCompositionUpdate={input.onCompositionUpdate}
          onCompositionEnd={input.onCompositionEnd}
        />
      </div>
      <div ref={cover} className="browser-isolated-cover" aria-hidden="true" />
      {frame && (
        <BrowserPagePrompts
          key={`${frame.documentId}:${frame.dialog?.id ?? frame.fileChooser?.id ?? ''}`}
          frame={frame}
          control={client.control}
          active={active}
        />
      )}
      {frame?.list && active && !nativeShown && (
        <BrowserPageList
          key={frame.list.id}
          list={frame.list}
          picture={image}
          page={surface}
          keyboard={keyboard}
          choose={(requestId, index) => client.fire({ type: 'choose-option', requestId, index })}
        />
      )}
      {(failure || metadataFailure || actionFailure || unconfirmedText) && (
        <div className="browser-remote-status">
          <ErrorNotice
            {...screenNoticeProps(actionFailure || metadataFailure || failure)}
            count={[failure, metadataFailure, actionFailure].filter(Boolean).length}
            role="status"
            onDismiss={() => {
              setFailure('');
              setMetadataFailure('');
              setActionFailure('');
            }}
          />
          {unconfirmedText && (
            <div className="browser-input-recovery" role="status">
              <span>{t('Some typed text could not be confirmed. Copy it before retrying.')}</span>
              <Button
                size="sm"
                onClick={() => {
                  void copyTextToClipboard(unconfirmedText).catch((error) =>
                    setActionFailure(String(error?.message || error))
                  );
                }}
              >
                {t('Copy')}
              </Button>
              <Button variant="quiet-danger" size="sm" onClick={() => client.clearUnconfirmedText()}>
                {t('Clear')}
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
});
