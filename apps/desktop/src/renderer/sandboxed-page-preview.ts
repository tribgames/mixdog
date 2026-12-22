// Full-window viewer for a remote local-page preview. The frame has
// `sandbox="allow-scripts"` and deliberately NOT `allow-same-origin`: an opaque
// origin with no access to this app's storage, pairing token or RPC socket.
// It loads the relay's /preview-frame page (own CSP permitting inline script)
// and receives the document by postMessage, so the page's scripts run. A
// srcdoc document inherits the relay page's CSP (no inline script), so that is
// only the fallback: markup, styles and images render, scripts stay inert.
import { withHeadScript, withSandboxStorageShim } from '../shared/sandbox-storage-shim';
import type { VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import { registerMobileBack } from './mobile-back';
import { PAGE_MEDIA_SHOWN } from './page-fetch-bridge';

const PREVIEW_FRAME_PATH = '/preview-frame';
const PREVIEW_READY = 'mixdog-preview-ready';
const PREVIEW_DOCUMENT = 'mixdog-preview-document';
export const PREVIEW_LINK = 'mixdog-preview-link';
const PREVIEW_PAINTED = 'mixdog-preview-painted';
const PREVIEW_READY_TIMEOUT_MS = 3000;
/** The longest a frame stays hidden waiting for its page to paint or load. */
const PREVIEW_REVEAL_TIMEOUT_MS = 8000;
const MAX_LINK_LENGTH = 8192;
/** Frames loadSandboxedPage navigated once already. */
const loadedFrames = new WeakSet<HTMLIFrameElement>();

/** The in-page half of link handling (plain ES5, no `</script`). A link
 *  click would navigate the frame itself away from the page, onto an address
 *  the app's frame policy refuses: the page went blank and stayed blank. The
 *  click is cancelled instead and the address handed to the app; in-page
 *  `#anchors`, `javascript:` links and clicks the page handles itself keep
 *  their own behaviour. */
const PREVIEW_LINK_SCRIPT = `(function () {
  var parentWindow = window.parent;
  if (!parentWindow || parentWindow === window) return;
  window.addEventListener('click', function (event) {
    if (event.defaultPrevented || event.button !== 0) return;
    var node = event.target;
    while (node && !(node.nodeType === 1 && /^(a|area)$/i.test(node.nodeName) && (node.hasAttribute('href') || node.hasAttribute('xlink:href')))) node = node.parentNode;
    if (!node) return;
    var raw = String(node.getAttribute('href') || node.getAttribute('xlink:href') || '').trim();
    if (/^javascript:/i.test(raw)) return;
    if (raw.charAt(0) === '#') {
      // Replaced, not pushed: an in-frame history entry would take the
      // phone's Back press meant for the app's panel. (A page that calls
      // history.pushState itself still adds one; its own Back/Forward needs it.)
      event.preventDefault();
      try { location.replace(raw); } catch (error) {}
      return;
    }
    event.preventDefault();
    var href;
    try { href = new URL(raw, document.baseURI).href; } catch (error) { return; }
    parentWindow.postMessage({ type: ${JSON.stringify(PREVIEW_LINK)}, href: href }, '*');
  });
  // The page has painted once (two frames after its DOM is ready): the app
  // shows the frame then, without waiting for slow images or fonts.
  function painted() {
    requestAnimationFrame(function () {
      requestAnimationFrame(function () {
        parentWindow.postMessage({ type: ${JSON.stringify(PREVIEW_PAINTED)} }, '*');
      });
    });
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', painted);
  else painted();
})();`;

/** `html` as the sandboxed frame receives it: the storage shim first (the
 *  opaque origin makes localStorage/sessionStorage throw), then the link
 *  handler, then the page. */
export function sandboxedPageDocument(html: string): string {
  return withSandboxStorageShim(withHeadScript(html, PREVIEW_LINK_SCRIPT));
}

/** Only a link the person just clicked: the page's script can post the same message unprompted, and an address it chose carries its data out. */
function openPageLink(href: unknown): void {
  if (!window.navigator.userActivation?.isActive) return;
  if (typeof href !== 'string' || href.length > MAX_LINK_LENGTH) return;
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    return;
  }
  if ((url.protocol !== 'https:' && url.protocol !== 'http:') || url.origin === window.location.origin) return;
  window.open(url.href, '_blank', 'noopener,noreferrer');
}

/** Reads the relay's /preview-frame page into the browser's cache while a page for it is still on its way, so the frame opens
 *  without a round trip of its own. Returns the cleanup. */
export function warmPreviewFrame(): () => void {
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.setAttribute('aria-hidden', 'true');
  frame.hidden = true;
  frame.src = PREVIEW_FRAME_PATH;
  document.body.append(frame);
  return () => frame.remove();
}

/** Loads `srcdoc` into a `sandbox="allow-scripts"` frame: through the relay's
 *  /preview-frame page when it answers, else as a plain srcdoc. Returns the
 *  cleanup. Shared by the full-window viewer and the visualize panel.
 *  `onShown` runs once the page has painted (never after the cleanup). `whole`: the page's pictures load once it is shown;
 *  `onShown` then waits for them too, and the scriptless fallback shows what `whole` gives, with all of them inside. */
export function loadSandboxedPage(
  frame: HTMLIFrameElement,
  page: string,
  onShown?: () => void,
  whole?: () => Promise<string>
): () => void {
  const srcdoc = sandboxedPageDocument(page);
  const onMessage = (event: MessageEvent): void => {
    if (event.source !== frame.contentWindow) return;
    const data = event.data as { type?: unknown; href?: unknown } | null;
    if (!data) return;
    if (data.type === PREVIEW_LINK) {
      openPageLink(data.href);
      return;
    }
    if (data.type === PREVIEW_PAINTED || data.type === PAGE_MEDIA_SHOWN) {
      if (sent) reveal(!whole || data.type === PAGE_MEDIA_SHOWN);
      return;
    }
    if (sent || data.type !== PREVIEW_READY) return;
    sent = true;
    clearTimeout(fallbackTimer);
    frame.contentWindow?.postMessage({ type: PREVIEW_DOCUMENT, html: srcdoc }, '*');
  };
  let sent = false;
  let stopped = false;
  const showScriptless = (html: string): void => {
    if (stopped) return;
    frame.removeAttribute('src');
    frame.srcdoc = html;
    loadsToReveal = loads + 1;
    scriptless = true;
  };
  const fallbackTimer = setTimeout(() => {
    if (sent) return;
    sent = true;
    if (!whole) {
      showScriptless(srcdoc);
      return;
    }
    // The frame has nothing to show until then.
    clearTimeout(revealTimer);
    void whole().then(
      (html) => showScriptless(sandboxedPageDocument(html)),
      () => showScriptless(srcdoc)
    );
  }, PREVIEW_READY_TIMEOUT_MS);
  window.addEventListener('message', onMessage);
  // The frame stays hidden (the panel's own background shows) until the page
  // itself has painted: the relay's blank /preview-frame page and a page not
  // yet painted are an opaque light canvas under the dark shell, one white
  // flash. The page's script reports its first paint; a srcdoc fallback runs
  // no script, so its load event reveals it. Load 1 is /preview-frame, load 2
  // the document written into it (a srcdoc fallback has just the one).
  let loads = 0;
  let loadsToReveal = 2;
  // The srcdoc fallback (no page script): its load is the only sign it is drawn.
  let scriptless = false;
  const priorVisibility = frame.style.visibility;
  let notifyShown = onShown;
  // `onShown` waits for the page's own paint report; a load or the timeout
  // only unhides the frame.
  const reveal = (painted: boolean): void => {
    clearTimeout(revealTimer);
    frame.removeEventListener('load', onLoad);
    frame.style.visibility = priorVisibility;
    if (!painted) return;
    const notify = notifyShown;
    notifyShown = undefined;
    notify?.();
  };
  const onLoad = (): void => {
    loads += 1;
    if (loads >= loadsToReveal) reveal(scriptless);
  };
  const revealTimer = setTimeout(() => reveal(false), PREVIEW_REVEAL_TIMEOUT_MS);
  frame.style.visibility = 'hidden';
  frame.addEventListener('load', onLoad);
  // A frame that already shows a page reloads in place by replacing its
  // entry: a pushed in-frame entry would take the phone's next Back press
  // meant for the panel (the top window sees no popstate for it).
  const shown = frame.contentWindow && loadedFrames.has(frame);
  loadedFrames.add(frame);
  if (shown) frame.contentWindow?.location.replace(new URL(PREVIEW_FRAME_PATH, window.location.href).href);
  else frame.src = PREVIEW_FRAME_PATH;
  return () => {
    stopped = true;
    clearTimeout(fallbackTimer);
    reveal(false);
    window.removeEventListener('message', onMessage);
  };
}

export function openSandboxedPagePreview(
  srcdoc: string,
  title: string,
  resourceFailures?: readonly VisualizeResourceFailure[]
): () => void {
  const overlay = document.createElement('div');
  overlay.setAttribute('role', 'dialog');
  overlay.setAttribute('aria-label', title);
  overlay.style.cssText =
    'position:fixed;inset:0;z-index:2147483000;display:flex;flex-direction:column;background:#fff;box-sizing:border-box;padding-bottom:env(safe-area-inset-bottom)';
  const bar = document.createElement('div');
  // The bar clears the notch / status bar on a phone.
  bar.style.cssText =
    'display:flex;align-items:center;gap:8px;padding:calc(6px + env(safe-area-inset-top)) calc(10px + env(safe-area-inset-right)) 6px calc(10px + env(safe-area-inset-left));background:#222;color:#fff;font:13px sans-serif';
  const label = document.createElement('span');
  label.style.cssText = 'flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap';
  label.textContent = title;
  const close = document.createElement('button');
  close.type = 'button';
  close.textContent = t('Close');
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.setAttribute('referrerpolicy', 'no-referrer');
  frame.style.cssText = 'flex:1;min-height:0;border:0;width:100%;background:#fff';
  const unload = loadSandboxedPage(frame, srcdoc);
  // The phone's back gesture closes the page instead of leaving the app.
  const unregisterBack = registerMobileBack(() => dismiss());
  const dismiss = (): void => {
    unregisterBack();
    unload();
    document.removeEventListener('keydown', onKey, true);
    overlay.remove();
  };
  const onKey = (event: KeyboardEvent): void => {
    if (event.key === 'Escape') dismiss();
  };
  close.addEventListener('click', dismiss);
  document.addEventListener('keydown', onKey, true);
  bar.append(label, close);
  overlay.append(bar);
  if (resourceFailures?.length) {
    const notice = document.createElement('div');
    notice.setAttribute('role', 'status');
    notice.style.cssText =
      'flex:0 0 auto;max-height:35%;display:flex;flex-direction:column;overflow:hidden;border-bottom:1px solid #444;background:#1c1c1e;color:#f5f5f5;font:12px/1.4 sans-serif';
    const heading = document.createElement('div');
    heading.style.cssText = 'flex:0 0 auto;padding:4px 10px 2px;font-weight:600;color:#ff6b6b';
    heading.textContent =
      resourceFailures.length === 1
        ? t('1 resource failed to load')
        : t('{{count}} resources failed to load', { count: resourceFailures.length });
    const list = document.createElement('ul');
    list.setAttribute('aria-label', t('Failed resources'));
    list.style.cssText = 'flex:1 1 auto;min-height:0;margin:0;padding:2px 10px 6px;list-style:none;overflow-y:auto';
    for (const failure of resourceFailures) {
      const item = document.createElement('li');
      item.style.cssText = 'display:flex;flex-wrap:wrap;gap:2px 8px;padding:2px 0';
      const ref = document.createElement('code');
      ref.style.cssText = 'color:#c8c8cc';
      ref.textContent = failure.reference;
      const reason = document.createElement('span');
      reason.style.cssText = 'flex:1 1 12em;min-width:0;overflow-wrap:anywhere';
      reason.textContent = failure.reason;
      item.append(ref, reason);
      list.append(item);
    }
    notice.append(heading, list);
    overlay.append(notice);
  }
  overlay.append(frame);
  document.body.append(overlay);
  return dismiss;
}
