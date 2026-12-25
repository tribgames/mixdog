/** The open lists of web pages. Chromium draws a page's `<select>` and `<datalist>` choices outside the picture the app
 *  shows, and names no place for them: the page's preload (preload/browser-list.ts) reports the list, the viewers draw
 *  it, and a choice is carried out by keys in the engine's own list, so the page sees what any choice gives it. */
import type { IpcMain, IpcMainEvent, Session, WebContents, WebFrameMain } from 'electron';

import {
  BROWSER_LIST_CHANNEL,
  type BrowserFramePlace,
  type BrowserListAnswer,
  type BrowserListBox,
  type BrowserListOption,
  type BrowserListReport,
  type BrowserListRequest,
} from '../../shared/browser-list';
import type { DesktopBrowserPageList } from '../../shared/contract';
import { type BrowserGuestStateStore, browserDocumentId } from './host-state';
import type { SessionTabStrip } from './tabs-close-result';

/** A frame that runs no preload never answers. */
const ANSWER_MS = 2_000;
const MAX_OPTIONS = 2_000;
const MAX_TEXT = 300;
const KEY_CODES: Record<string, number> = { ArrowDown: 40, ArrowUp: 38, End: 35, Enter: 13, Escape: 27, Home: 36 };
const LIST_CHANGED = 'Browser list changed; the choice was not sent.';

/** Where the person is who opened a list: it stands there alone, and takes the focus nowhere else. */
export type BrowserListViewer = 'pane' | 'client';

type Press = (method: string, params: Record<string, unknown>) => Promise<unknown>;

interface OpenList {
  id: string;
  viewer: BrowserListViewer;
  /** Its number in its own frame. */
  local: number;
  frame: WebFrameMain;
  /** Where its frame stands in the page; null until told. */
  place: BrowserFramePlace | null;
  documentId: string;
  box: BrowserListBox;
  list: Omit<DesktopBrowserPageList, 'id' | 'box'>;
}

const finite = (value: unknown): number => (typeof value === 'number' && Number.isFinite(value) ? value : 0);
const text = (value: unknown): string => (typeof value === 'string' ? value.slice(0, MAX_TEXT) : '');
const boxOf = (value: BrowserListBox | undefined): BrowserListBox => ({
  x: finite(value?.x),
  y: finite(value?.y),
  width: finite(value?.width),
  height: finite(value?.height),
});
function optionOf(value: BrowserListOption): BrowserListOption {
  return {
    label: text(value?.label),
    ...(value?.detail ? { detail: text(value.detail) } : {}),
    ...(value?.group ? { group: text(value.group) } : {}),
    ...(value?.separator ? { separator: true } : {}),
    ...(value?.disabled ? { disabled: true } : {}),
  };
}

export type BrowserPageLists = ReturnType<typeof createBrowserPageLists>;

export function createBrowserPageLists(host: {
  ipc: Pick<IpcMain, 'on' | 'removeListener'>;
  /** The Browser Use partition's session, asked for only once a page speaks: it is made with the first page. */
  partition(): Session;
  state: BrowserGuestStateStore;
  press(guest: WebContents, method: string, params: Record<string, unknown>): Promise<unknown>;
}) {
  const { state } = host;
  const opened = new Map<WebContents, OpenList>();
  const viewers = new WeakMap<WebContents, BrowserListViewer>();
  const asked = new Map<number, { frame: WebFrameMain; answer(value: unknown): void }>();
  let serial = 0;

  function ask<T>(frame: WebFrameMain, request: BrowserListRequest): Promise<T | null> {
    if (frame.isDestroyed()) return Promise.resolve(null);
    serial += 1;
    const id = serial;
    return new Promise((resolve) => {
      const answer = (value: unknown) => {
        clearTimeout(timer);
        asked.delete(id);
        resolve(value as T | null);
      };
      const timer = setTimeout(answer, ANSWER_MS, null);
      asked.set(id, { frame, answer });
      frame.send(BROWSER_LIST_CHANNEL, id, request);
    });
  }

  /** Each frame around the list tells where the one inside it stands. */
  async function placeOf(frame: WebFrameMain): Promise<BrowserFramePlace | null> {
    let place: BrowserFramePlace = { x: 0, y: 0, scaleX: 1, scaleY: 1 };
    for (let outer = frame.parent; outer; outer = outer.parent) {
      const at = await ask<BrowserFramePlace>(outer, { type: 'place' });
      if (!at) return null;
      const [scaleX, scaleY] = [finite(at.scaleX), finite(at.scaleY)];
      place = {
        x: finite(at.x) + place.x * scaleX,
        y: finite(at.y) + place.y * scaleY,
        scaleX: place.scaleX * scaleX,
        scaleY: place.scaleY * scaleY,
      };
    }
    return place;
  }

  async function open(guest: WebContents, frame: WebFrameMain, report: Extract<BrowserListReport, { type: 'open' }>) {
    // The agent's own clicks on a page put nothing before the person.
    if (state.for(guest).actor !== 'person') return;
    const previous = opened.get(guest);
    serial += 1;
    const entry: OpenList = {
      id: `list_${serial}`,
      viewer: viewers.get(guest) ?? 'pane',
      local: finite(report.id),
      frame,
      place: previous?.frame === frame ? previous.place : null,
      documentId: browserDocumentId(state, guest),
      box: boxOf(report.box),
      list: {
        kind: report.kind === 'suggestions' ? 'suggestions' : 'select',
        options: (Array.isArray(report.options) ? report.options : []).slice(0, MAX_OPTIONS).map(optionOf),
        selected: Math.trunc(finite(report.selected)),
      },
    };
    opened.set(guest, entry);
    entry.place ??= await placeOf(frame);
    if (!entry.place && opened.get(guest) === entry) opened.delete(guest);
  }

  /** Has the page act on the list; whether it still had it. */
  async function answer(entry: OpenList, index: number | null, press: Press): Promise<boolean> {
    const reply = await ask<BrowserListAnswer>(entry.frame, { type: 'choose', id: entry.local, index });
    if (!reply?.taken) return false;
    if (!reply.keys) return true;
    try {
      const events = reply.keys.flatMap((key) => {
        const params = { key, code: key, windowsVirtualKeyCode: KEY_CODES[key] };
        return ['rawKeyDown', 'keyUp'].map((type) => press('Input.dispatchKeyEvent', { type, ...params }));
      });
      await Promise.all(events);
    } finally {
      await ask(entry.frame, { type: 'settle' });
    }
    return true;
  }

  /** The list goes, and the engine's own with it. */
  function close(guest: WebContents): void {
    const entry = opened.get(guest);
    if (!entry) return;
    opened.delete(guest);
    void answer(entry, null, (method, params) => host.press(guest, method, params)).catch(() => undefined);
  }

  function hear({ sender: guest, senderFrame: frame }: IpcMainEvent, report: BrowserListReport): void {
    if (!frame || guest.session !== host.partition()) return;
    if (report?.type === 'answer') {
      const waiting = asked.get(report.ask);
      if (waiting?.frame === frame) waiting.answer(report.answer);
      return;
    }
    if (report?.type === 'open') {
      void open(guest, frame, report);
      return;
    }
    const entry = opened.get(guest);
    if (report?.type === 'scrolled') {
      for (let around: WebFrameMain | null | undefined = entry?.frame; around; around = around.parent) {
        if (around === frame) close(guest);
      }
      return;
    }
    if (!entry || entry.frame !== frame || entry.local !== report?.id) return;
    if (report.type === 'moved') entry.box = boxOf(report.box);
    else if (report.type === 'closed') opened.delete(guest);
  }
  host.ipc.on(BROWSER_LIST_CHANNEL, hear);

  return {
    /** The person acts on the page from here. */
    used(guest: WebContents, viewer: BrowserListViewer): void {
      viewers.set(guest, viewer);
    },
    describe(guest: WebContents, viewer: BrowserListViewer): DesktopBrowserPageList | undefined {
      const entry = opened.get(guest);
      if (!entry?.place || entry.viewer !== viewer) return undefined;
      if (entry.documentId !== browserDocumentId(state, guest) || entry.frame.isDestroyed()) {
        opened.delete(guest);
        return undefined;
      }
      const { place, box } = entry;
      return {
        id: entry.id,
        ...entry.list,
        box: {
          x: place.x + box.x * place.scaleX,
          y: place.y + box.y * place.scaleY,
          width: box.width * place.scaleX,
          height: box.height * place.scaleY,
        },
      };
    },
    async choose(guest: WebContents, choice: { requestId: string; index: number | null }, press: Press): Promise<void> {
      const entry = opened.get(guest);
      const { index } = choice;
      const known = entry?.id === choice.requestId ? entry : null;
      // Closed meanwhile: nothing is left to close.
      if (!known && index === null) return;
      const option = known && index !== null ? known.list.options[index] : undefined;
      if (!known || (index !== null && (!option || option.disabled))) throw new Error(LIST_CHANGED);
      opened.delete(guest);
      if (!(await answer(known, index, press)) && index !== null) throw new Error(LIST_CHANGED);
    },
    /** Another tab shown closes the list of the one left. */
    closing<T extends Pick<SessionTabStrip, 'select' | 'create'>>(
      strip: T,
      currentGuest: (viewer: string) => WebContents | null | undefined
    ): T {
      const leaving =
        <A extends [string, ...unknown[]]>(change: (...args: A) => void) =>
        (...args: A): void => {
          const left = currentGuest(args[0]);
          change(...args);
          if (left && currentGuest(args[0]) !== left) close(left);
        };
      return { ...strip, select: leaving(strip.select), create: leaving(strip.create) };
    },
    dispose(): void {
      host.ipc.removeListener(BROWSER_LIST_CHANNEL, hear);
      for (const { answer: end } of asked.values()) end(null);
      opened.clear();
    },
  };
}
