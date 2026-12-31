import type { OverPagePlace } from '../shared/browser-over-page';
import { appDragging, onAppDrag } from './app-drag';
import { giveKeysTo } from './approval-focus';
import { copyOverPage, type OverPageCopy } from './over-page';
import { onPersonAsked, personAskedOver } from './waits-for-person';

/** How long something that opens over the page waits for the page's picture to stand in for it. A page that draws gives
 *  one in well under this; one that does not must not keep the app's own UI out of sight. */
const PICTURE_WAIT_MS = 250;
/** The browser's own floor for telling whether an element is covered. */
const COVER_DELAY_MS = 100;
/** Geometry re-check for a pane that moves without a DOM change. */
const GEOMETRY_FALLBACK_MS = 250;

/** What opens over the page and is typed in itself. */
const TAKES_FOCUS = '[aria-modal="true"], [role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]';

type Rect = { x: number; y: number; width: number; height: number };

/** Keeps the page's own view over its pane (`face`) while nothing of the app is drawn over it. A native view paints above
 *  the whole document, so whatever covers the pane parks it, and the page's picture takes over. */
export function presentPageNatively(options: {
  face: HTMLElement;
  /** An empty layer over all of the pane, its floating controls included: what covers the page covers it. */
  cover: Element;
  /** Takes the typing for the page's picture. */
  keyboard(): HTMLElement | null;
  page(): { webContentsId: number; dialog?: unknown; fileChooser?: unknown; nativeOff?: boolean } | null;
  present(
    rect: Rect | null,
    placement?: { focus: boolean; over: OverPagePlace[] }
  ): Promise<{ enabled: boolean; shown: boolean; focused?: boolean }>;
  /** Settles with the page's picture drawn in the pane. */
  picture(): Promise<unknown>;
  shown(shown: boolean): void;
}): {
  recheck(): void;
  giveKeyboard(): void;
  stop(): void;
  /** Stops and takes the page out; `pictured`, asked once it is: the pane goes on showing its picture. */
  end(pictured: () => boolean): Promise<void>;
} {
  const { face } = options;
  let stopped = false;
  let clear = false;
  let composing = false;
  let animation = 0;
  let shown = false;
  let sent = '';
  let wanted: { rect: Rect | null; over: OverPagePlace[]; gives: boolean; asked: boolean } | null = null;
  /** The page is to have the keyboard, though it is shown already. */
  let gives = false;
  /** What the person is asked in the page's place. */
  let asker: HTMLElement | null = null;
  /** What got the keys from the page, which has them again as it returns. */
  let lent: HTMLElement | null = null;
  /** Ends the wait for the page's picture. */
  let hurry = () => {};
  let inFlight = false;
  const copies = new Map<HTMLElement, OverPageCopy>();

  const floating = () => [
    ...(face.closest('.browser-pane-content')?.querySelectorAll<HTMLElement>('[data-over-page]') ?? []),
  ];
  const freeRect = (): Rect | null => {
    const page = options.page();
    if (!clear || !page || page.dialog || page.fileChooser || document.visibilityState === 'hidden') return null;
    if (appDragging() || asker) return null;
    // Typed text in the making stays where it began.
    if (composing && !shown) return null;
    // An open menu of a floating control belongs over the page too.
    if (floating().some((control) => control.querySelector('[aria-expanded="true"]'))) return null;
    const bounds = face.getBoundingClientRect();
    const left = Math.max(0, bounds.left);
    const top = Math.max(0, bounds.top);
    const right = Math.min(window.innerWidth, bounds.right);
    const bottom = Math.min(window.innerHeight, bounds.bottom);
    return right - left < 2 || bottom - top < 2 ? null : { x: left, y: top, width: right - left, height: bottom - top };
  };
  const closeCopies = () => {
    for (const copy of copies.values()) copy.close();
    copies.clear();
  };
  const places = (): OverPagePlace[] => {
    const controls = new Set(floating().filter((control) => control.getClientRects().length));
    for (const [control, copy] of copies) {
      if (controls.has(control)) continue;
      copy.close();
      copies.delete(control);
    }
    for (const control of controls) {
      const copy = copies.get(control) ?? copyOverPage(control);
      if (copy) copies.set(control, copy);
    }
    return [...copies.values()].map((copy) => copy.place());
  };
  const report = (next: boolean) => {
    if (shown === next) return;
    shown = next;
    if (!next) closeCopies();
    options.shown(next);
    if (next) schedule();
  };
  const lendKeys = () => {
    if (!asker) return;
    lent = asker;
    giveKeysTo(asker);
  };
  /** Typing goes on in the picture, unless what opened took the focus. */
  const typeOn = () => {
    const prompt = face.parentElement?.querySelector<HTMLElement>('.browser-page-prompt');
    if (asker) lendKeys();
    else if (prompt) giveKeysTo(prompt);
    else if (!document.activeElement?.closest(TAKES_FOCUS)) options.keyboard()?.focus({ preventScroll: true });
  };
  const park = async (asked: boolean) => {
    if (shown && !asked && document.visibilityState !== 'hidden') {
      await Promise.race([
        options.picture().catch(() => {}),
        new Promise((resolve) => window.setTimeout(resolve, PICTURE_WAIT_MS)),
        new Promise<void>((resolve) => {
          hurry = resolve;
        }),
      ]);
      if (stopped || wanted) return;
    }
    const { focused } = await options.present(null);
    if (stopped) return;
    report(false);
    if (focused) typeOn();
  };
  const place = async (rect: Rect, over: OverPagePlace[], gives: boolean) => {
    const active = document.activeElement;
    const typed = active === options.keyboard() || (lent && (active === document.body || lent.contains(active)));
    lent = null;
    const focus = (gives || !shown) && document.hasFocus() && Boolean(typed);
    const result = await options.present(rect, { focus, over });
    if (stopped) return;
    report(result.shown);
  };
  const flush = () => {
    if (stopped || inFlight || !wanted) return;
    const { rect, over, gives, asked } = wanted;
    wanted = null;
    inFlight = true;
    (rect ? place(rect, over, gives) : park(asked))
      .catch(() => {
        if (!stopped) report(false);
      })
      .finally(() => {
        inFlight = false;
        flush();
      });
  };
  const check = () => {
    animation = 0;
    if (stopped) return;
    const page = options.page();
    if (page?.nativeOff) {
      report(false);
      if (document.hasFocus() && document.activeElement === document.body) options.keyboard()?.focus();
      stop();
      return;
    }
    // What the person has to answer takes the place at once, with or without a picture of the page.
    const asking = personAskedOver(face);
    if (asking !== asker) {
      asker = asking;
      // A dialog takes the focus itself, and notes who had it.
      window.requestAnimationFrame(() => {
        if (!stopped && document.activeElement === options.keyboard()) lendKeys();
      });
    }
    const asked = Boolean(page?.dialog || page?.fileChooser || asker);
    if (asked) hurry();
    const rect = freeRect();
    const over = rect && shown ? places() : [];
    const key = rect ? JSON.stringify([page?.webContentsId, rect, over]) : '';
    if (key === sent && !(rect && gives)) return;
    sent = key;
    wanted = { rect, over, gives, asked };
    gives = false;
    flush();
  };
  function schedule() {
    if (!stopped && !animation) animation = window.requestAnimationFrame(check);
  }
  const compositionStarted = () => {
    composing = true;
  };
  const compositionEnded = () => {
    composing = false;
    schedule();
  };
  let unwatch = () => {};
  const watch = () => {
    const mutations = new MutationObserver(schedule);
    const resizes = new ResizeObserver(schedule);
    // Unlike a hit test, this counts what takes no pointer (a tooltip) and leaves out what is not seen.
    const covers = new IntersectionObserver(
      (entries) => {
        clear = (entries.at(-1) as IntersectionObserverEntry & { isVisible: boolean }).isVisible;
        schedule();
      },
      { threshold: [0, 1], trackVisibility: true, delay: COVER_DELAY_MS } as IntersectionObserverInit
    );
    mutations.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
    resizes.observe(face);
    covers.observe(options.cover);
    face.addEventListener('compositionstart', compositionStarted);
    face.addEventListener('compositionend', compositionEnded);
    window.addEventListener('resize', schedule);
    document.addEventListener('scroll', schedule, true);
    document.addEventListener('visibilitychange', schedule);
    const fallback = window.setInterval(schedule, GEOMETRY_FALLBACK_MS);
    const unheard = onAppDrag(schedule);
    const unasked = onPersonAsked(() => {
      window.cancelAnimationFrame(animation);
      check();
    });
    unwatch = () => {
      unheard();
      unasked();
      window.clearInterval(fallback);
      mutations.disconnect();
      resizes.disconnect();
      covers.disconnect();
      face.removeEventListener('compositionstart', compositionStarted);
      face.removeEventListener('compositionend', compositionEnded);
      window.removeEventListener('resize', schedule);
      document.removeEventListener('scroll', schedule, true);
      document.removeEventListener('visibilitychange', schedule);
    };
  };
  // A host that shows pictures only says so at once.
  void options.present(null).then(
    ({ enabled }) => {
      if (enabled && !stopped) watch();
    },
    () => {}
  );
  function stop() {
    if (stopped) return;
    stopped = true;
    window.cancelAnimationFrame(animation);
    unwatch();
    closeCopies();
  }
  return {
    recheck: schedule,
    giveKeyboard() {
      gives = shown;
      schedule();
    },
    stop,
    async end(pictured) {
      stop();
      const { focused } = await options.present(null);
      if (focused && pictured()) typeOn();
    },
  };
}
