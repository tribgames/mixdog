import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import { MOVING_PICTURE_FRAME, SMIL_START_SCRIPT } from '../shared/moving-picture';
import { withHeadScript } from '../shared/sandbox-storage-shim';
import type { VisualizePaneView } from '../shared/visualize';
import { t } from './i18n';
import { loadSandboxedPage } from './sandboxed-page-preview';
import {
  buildInlineDocument,
  INLINE_FRAME_SANDBOX,
  inlineMarkupMoves,
  inlineThemeFromDocument,
  MOVING_FRAME_SANDBOX,
  renderInlineContent,
} from './visualize-inline';
import { watchTouchZoom } from './touch-zoom';
import { serveFrameZoom, withFrameZoomBridge } from './visualize-frame-zoom';
import { enforceVisualizeFrameCap } from './visualize-live-frames';
import { takeVisualizePageLanding } from './visualize-page-memory';
import { framePointInWindow } from './visualize-zoom';
import { dispatchZoomAt } from './zoom-target';
import { emptyStateHost } from './empty-state-host';

type InlineState =
  | { status: 'loading' }
  | { status: 'ready'; doc: string; apart: boolean }
  | { status: 'error'; error: string };

/** Present only on a paired remote client. */
const isRemoteClient = () => Boolean(window.mixdogDesktop?.visualizePaneSource);

/** Whether a frame without the app's origin gets a process of its own here. Chromium's do, the app's window included; an
 *  Android WebView has one process for all its frames, and no other engine says. */
function framesRunApart(): boolean {
  if (!isRemoteClient()) return true;
  const { userAgentData } = navigator as Navigator & { userAgentData?: { brands?: Array<{ brand: string }> } };
  const brands = userAgentData?.brands?.map(({ brand }) => brand) ?? [];
  return brands.includes('Chromium') && !brands.includes('Android WebView');
}

export function InlinePaneContent({
  pane,
  pageKey,
  onRendered,
}: {
  pane: VisualizePaneView;
  /** Where the pane is remembered (visualizePageKey). */
  pageKey?: string;
  /** Called once per mount with the failure, or nothing on success. */
  onRendered?(error?: string): void;
}) {
  const content = pane.inline;
  const [state, setState] = useState<InlineState>({ status: 'loading' });
  // State pushes hand over a fresh (deep-equal) content object each time, e.g.
  // the one a problem report itself triggers: only a change of what is drawn
  // renders again, so one render files one report.
  const kind = content?.kind;
  const source = content?.source;
  // biome-ignore lint/correctness/useExhaustiveDependencies: keyed on the drawn kind and source; the callback is read once
  useEffect(() => {
    if (!content) return;
    let alive = true;
    const theme = inlineThemeFromDocument();
    void renderInlineContent(content, theme).then((result) => {
      if (!alive) return;
      if (result.ok) {
        const apart =
          (content.kind === 'svg' || content.kind === 'html') && inlineMarkupMoves(result.html) && framesRunApart();
        setState({ status: 'ready', doc: buildInlineDocument(result.html, theme), apart });
        // A frame apart paints later than this window does: it tells once it has loaded.
        if (!apart) onRendered?.();
      } else {
        setState({ status: 'error', error: result.error });
        onRendered?.(result.error);
      }
    });
    return () => {
      alive = false;
    };
  }, [kind, source]);
  // The frame comes with the drawn content, after its tab was counted.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a drawn frame is the trigger
  useLayoutEffect(enforceVisualizeFrameCap, [state]);
  if (!content)
    return (
      <div className="visualize-empty mx-empty-state" ref={emptyStateHost}>
        {t('Nothing to show.')}
      </div>
    );
  if (state.status === 'loading')
    return (
      <div className="visualize-empty mx-empty-state" ref={emptyStateHost}>
        {t('Loading…')}
      </div>
    );
  if (state.status === 'error') {
    return (
      <div className="visualize-inline-error" role="alert">
        <strong>{t('Could not render the {{kind}}', { kind: content.kind })}</strong>
        <pre className="visualize-inline-error-message">{state.error}</pre>
        <span className="visualize-inline-error-label">{t('Source')}</span>
        <pre className="visualize-inline-error-source">{content.source}</pre>
      </div>
    );
  }
  if (state.apart)
    return <MovingPicture key={state.doc} doc={state.doc} title={pane.label} onLoaded={() => onRendered?.()} />;
  return (
    <iframe
      // A new render is a new frame: changing a loaded frame's srcdoc pushes
      // an in-frame history entry that takes the phone's Back press.
      key={state.doc}
      title={pane.label}
      sandbox={INLINE_FRAME_SANDBOX}
      referrerPolicy="no-referrer"
      allow="fullscreen"
      srcDoc={state.doc}
      data-visualize-inline={content.kind}
      onLoad={(event) => {
        watchInlinePinch(event.currentTarget);
        const scroll = pageKey ? takeVisualizePageLanding(pageKey)?.scroll : undefined;
        if (scroll) event.currentTarget.contentWindow?.scrollTo(scroll.x, scroll.y);
      }}
    />
  );
}

function MovingPicture({ doc, title, onLoaded }: { doc: string; title: string; onLoaded(): void }) {
  const [frame, setFrame] = useState<HTMLIFrameElement | null>(null);
  const loaded = useRef(false);
  const remote = isRemoteClient();
  const [name] = useState(() => (remote ? undefined : `${MOVING_PICTURE_FRAME}${crypto.randomUUID()}`));
  useEffect(() => {
    if (!frame) return undefined;
    const unserve = serveFrameZoom(frame);
    // On the desktop the main process puts the app's scripts into the loaded frame (host-pane-frame.ts). The relay's app
    // page lets no script into a srcdoc, so there the frame loads as a remote page's does, with the scripts in its head.
    const unload = remote
      ? loadSandboxedPage(frame, withHeadScript(withFrameZoomBridge(doc), SMIL_START_SCRIPT))
      : undefined;
    return () => {
      unload?.();
      unserve();
    };
  }, [frame, remote, doc]);
  return (
    <iframe
      ref={setFrame}
      name={name}
      title={title}
      sandbox={MOVING_FRAME_SANDBOX}
      referrerPolicy="no-referrer"
      allow="fullscreen"
      srcDoc={remote ? undefined : doc}
      onLoad={() => {
        if (loaded.current) return;
        loaded.current = true;
        onLoaded();
      }}
    />
  );
}

const inlinePinches = new WeakMap<HTMLIFrameElement, () => void>();

/** A pinch inside the frame zooms the panel it is in. The frame runs no
 *  script, so the listener is this document's, on the frame's document
 *  (reachable: same origin, see INLINE_FRAME_SANDBOX); each load replaces it. */
function watchInlinePinch(frame: HTMLIFrameElement): void {
  inlinePinches.get(frame)?.();
  const doc = frame.contentDocument;
  if (!doc) return;
  inlinePinches.set(
    frame,
    watchTouchZoom(
      doc,
      { pinch: (ratio, at) => dispatchZoomAt(ratio > 1 ? 'in' : 'out', at, undefined, ratio) },
      (point) => framePointInWindow(frame, point)
    )
  );
}
