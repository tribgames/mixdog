/** Chromium detaches a closing page's view from its contents before it shuts
 *  the frame tree down. That shutdown still runs JavaScript: it reports the
 *  frames, the sound and the debugger that go, and rejects the commands in
 *  flight, all while isDestroyed() is false. What shows the page or makes it
 *  paint then (capturePage, throttling, a screenshot, focus emulation, and so
 *  the debugger attached anew) reads the missing delegate and crashes the main
 *  process. */
import type { App, Debugger, WebContents } from 'electron';

const watched = new WeakSet<object>();
const closing = new WeakSet<object>();
const detaching = new WeakMap<object, number>();

const LIFE_EVENTS = ['did-navigate', 'render-view-deleted', 'render-process-gone', 'close'] as const;

/** Refuses such calls for every page of the app, whoever makes them, from the moment its teardown starts. `note` is told
 *  the last one and what befell its page before, by number and name alone: a crash report carries both. */
export function guardPageTeardown(app: Pick<App, 'on'>, note: (key: string, value: string) => void = () => {}): void {
  app.on('web-contents-created', (_event, contents) => refuseWhileGoing(contents, note));
}

interface PageState {
  id: number;
  life: string;
  going: boolean;
  note(key: string, value: string): void;
}

function pass<T>(page: PageState, name: string, call: () => T): T {
  if (page.going) throw new Error('browser page is unavailable');
  page.note('page-life', `${page.id} ${page.life}`);
  page.note('page-call', `${page.id} ${name} entered`);
  try {
    return call();
  } finally {
    page.note('page-call', `${page.id} ${name} returned`);
  }
}

function refuseWhileGoing(contents: WebContents, note: PageState['note']): void {
  const page: PageState = { id: contents.id, life: 'created', going: false, note };
  const events = contents as NodeJS.EventEmitter;
  for (const event of LIFE_EVENTS) {
    events.on(event, () => {
      if (!page.going) page.life = event;
    });
  }
  // Electron emits it first of all as it deletes a page, however that came about; its typings leave it out.
  events.once('will-destroy', () => {
    page.going = true;
    page.life = 'will-destroy';
    closing.add(contents);
  });

  const capturePage = contents.capturePage.bind(contents) as (...args: unknown[]) => Promise<Electron.NativeImage>;
  contents.capturePage = async (...args: unknown[]) => pass(page, 'capturePage', () => capturePage(...args));

  const setThrottling = contents.setBackgroundThrottling.bind(contents);
  // Electron's `backgroundThrottling` property sets through it too.
  contents.setBackgroundThrottling = (allowed) => {
    if (!page.going) pass(page, 'setBackgroundThrottling', () => setThrottling(allowed));
  };

  guardDebugger(contents.debugger, page);
}

/** Apart from the page's own: Electron holds a debugger strongly, and what it reaches, as the page would be, is never
 *  freed. */
function guardDebugger(port: Debugger, page: PageState): void {
  const attach = port.attach.bind(port);
  port.attach = (...args) => pass(page, 'debugger.attach', () => attach(...args));
  const sendCommand = port.sendCommand.bind(port);
  port.sendCommand = async (...args) => pass(page, args[0], () => sendCommand(...args));
}

export function watchGuestTeardown(guest: WebContents): void {
  if (watched.has(guest)) return;
  watched.add(guest);
  const mark = () => closing.add(guest);
  // Electron emits 'close' when the page closes itself, ahead of destruction;
  // its typings list no such WebContents event.
  (guest as NodeJS.EventEmitter).once('close', mark);
  guest.once('destroyed', mark);
}

/** The debugger detached: the page may be mid-teardown until this turn ends.
 *  A page that survives (a deliberate or DevTools detach) is usable again on
 *  the next one. */
export function markGuestDetaching(guest: WebContents): void {
  detaching.set(guest, (detaching.get(guest) ?? 0) + 1);
  setImmediate(() => {
    const remaining = (detaching.get(guest) ?? 1) - 1;
    if (remaining > 0) detaching.set(guest, remaining);
    else detaching.delete(guest);
  });
}

/** Whether a native call on the page must be refused. */
export function guestTearingDown(guest: object): boolean {
  return closing.has(guest) || detaching.has(guest);
}

/** Whether the page is closing or destroyed, never to be usable again. */
export function guestClosing(guest: object): boolean {
  return closing.has(guest);
}
