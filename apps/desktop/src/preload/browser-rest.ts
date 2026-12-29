import { contextBridge, ipcRenderer } from 'electron';

/** How often a frame that records looks whether it still does; late in a busy page, which then rests later. */
const LOOK_MS = 1_000;

/** Runs in the page's own world. In a rest it is not to notice (`unnoticed`), its documents count as seen, and as having
 *  the focus they had. `captures` hears of each track of a camera, a microphone or a screen that goes live.
 *  Returns whether one still is. */
function patchPage(
  isTop: boolean,
  unnoticed: () => boolean,
  focusKept: () => boolean,
  captures: () => void
): () => boolean {
  const { apply } = Reflect;
  const patch = <T extends object>(
    prototype: T | undefined,
    name: string,
    key: 'get' | 'value',
    answer: (told: unknown, self: T) => unknown
  ) => {
    const own = prototype && Object.getOwnPropertyDescriptor(prototype, name);
    if (!own?.[key]) return;
    const told = new Proxy(own[key], {
      apply: (target, self, args) => answer(apply(target, self, args), self),
    });
    Object.defineProperty(prototype, name, { ...own, [key]: told });
  };
  for (const [name, away, seen] of [
    ['hidden', true, false],
    ['webkitHidden', true, false],
    ['visibilityState', 'hidden', 'visible'],
    ['webkitVisibilityState', 'hidden', 'visible'],
  ] as const) {
    // A document in no window (DOMParser's) is truly hidden.
    patch(Document.prototype, name, 'get', (told, self) =>
      told === away && self.defaultView && unnoticed() ? seen : told
    );
  }
  patch(
    Document.prototype,
    'hasFocus',
    'value',
    (told, self) => told || (self === document && (isTop ? unnoticed() : focusKept()))
  );

  // Taken before the page can replace them. A track is held weakly and not listened to, which would hold it: one the page
  // drops ends with it, and its camera.
  const { WeakRef: Weak } = globalThis;
  const { deref } = Weak.prototype;
  const { then } = Promise.prototype;
  const { getTracks } = MediaStream.prototype;
  const readyState = Object.getOwnPropertyDescriptor(MediaStreamTrack.prototype, 'readyState')?.get as () => string;
  const tracksOf = (stream: MediaStream): MediaStreamTrack[] => apply(getTracks, stream, []);
  let recording: WeakRef<MediaStreamTrack>[] = [];
  const records = (): boolean => {
    const live: typeof recording = [];
    for (let at = 0; at < recording.length; at += 1) {
      const track = apply(deref, recording[at], []);
      if (track && apply(readyState, track, []) === 'live') live[live.length] = recording[at];
    }
    recording = live;
    return live.length > 0;
  };
  const recorded = (track: MediaStreamTrack): boolean => {
    for (let at = 0; at < recording.length; at += 1) if (apply(deref, recording[at], []) === track) return true;
    return false;
  };
  const follow = (track: MediaStreamTrack) => {
    recording[recording.length] = new Weak(track);
    if (records()) captures();
  };
  const opens = (stream: unknown) => {
    const opened = (own: MediaStream) => {
      const tracks = tracksOf(own);
      for (let at = 0; at < tracks.length; at += 1) follow(tracks[at]);
    };
    apply(then, stream, [opened, () => undefined]);
    return stream;
  };
  const devices = globalThis.MediaDevices?.prototype;
  patch(devices, 'getUserMedia', 'value', opens);
  patch(devices, 'getDisplayMedia', 'value', opens);
  patch(MediaStreamTrack.prototype, 'clone', 'value', (copy, self) => {
    if (recorded(self)) follow(copy as MediaStreamTrack);
    return copy;
  });
  patch(MediaStream.prototype, 'clone', 'value', (copy, self) => {
    // Its tracks are copies of the stream's own, in their order; one drawn on a canvas records nothing.
    const tracks = tracksOf(self);
    const copies = tracksOf(copy as MediaStream);
    for (let at = 0; at < tracks.length; at += 1) if (recorded(tracks[at])) follow(copies[at]);
    return copy;
  });
  return records;
}

/** A page nobody looks at becomes a hidden tab (main/browser/page-power.ts). One that only the person uses is told, as in
 *  any browser: it saves a draft, or pauses. One that an agent or a phone works in is not: a list it closes, or data it
 *  reads again, when its window loses the focus would change under the next step. */
export function keepRestUnseen(target: Window, isTop: boolean): void {
  const { document } = target;
  /** Whether the page is not to notice the rest it is hidden in; undefined while it is seen. */
  let hiddenUnnoticed: boolean | undefined;
  let changeUnnoticed = false;
  let windowLeft = false;
  let left: EventTarget | null = null;
  const ask = (): boolean => ipcRenderer.sendSync('mixdog-browser-page-rests') === true;
  const unnoticed = (): boolean => {
    if (document.visibilityState !== 'hidden') return ask();
    hiddenUnnoticed ??= ask();
    return hiddenUnnoticed;
  };
  const unseen: Record<string, (event: Event) => boolean> = {
    visibilitychange() {
      changeUnnoticed = hiddenUnnoticed ?? ask();
      hiddenUnnoticed = document.visibilityState === 'hidden' ? changeUnnoticed : undefined;
      return changeUnnoticed;
    },
    // Follows the other.
    webkitvisibilitychange: () => changeUnnoticed,
    blur({ target: from }) {
      // The page keeps its focus while it is used; a frame also loses it to another frame.
      if (document.hasFocus() || !unnoticed()) return false;
      if (from === target) windowLeft = true;
      else left = from;
      return true;
    },
    // Follows the blur of the same element.
    focusout: ({ target: from }) => from === left,
    focus({ target: to }) {
      if (to !== target) return to === left;
      const was = windowLeft;
      windowLeft = false;
      if (left !== document.activeElement) left = null;
      return was;
    },
    focusin({ target: to }) {
      const was = to === left;
      if (was) left = null;
      return was;
    },
  };
  for (const [type, isUnseen] of Object.entries(unseen)) {
    target.addEventListener(
      type,
      (event) => {
        if (event.isTrusted && isUnseen(event)) event.stopImmediatePropagation();
      },
      true
    );
  }
  /** Open while the frame records: it closes with the frame, its document or its process as well. */
  let recording: MessagePort | undefined;
  const captures = (): void => {
    if (recording) return;
    const { port1, port2 } = new MessageChannel();
    recording = port1;
    ipcRenderer.postMessage('mixdog-browser-page-captures', null, [port2]);
    const timer = setInterval(() => {
      if (records()) return;
      clearInterval(timer);
      recording = undefined;
      port1.close();
    }, LOOK_MS);
  };
  const records: () => boolean = contextBridge.executeInMainWorld({
    func: patchPage,
    args: [isTop, unnoticed, () => windowLeft, captures],
  });
}
