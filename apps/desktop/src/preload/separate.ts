// `window.mixdogDesktop.separate`: parts of the app in windows of their own (main/separate). Main names the window's place
// in it at creation: this PC's main window (`main`), or one part (its JSON). Any other window gets none.
import type { IpcRenderer } from 'electron';
import {
  SEPARATE_IPC,
  type SeparateBegun,
  type SeparateEvent,
  type SeparateHandover,
  type SeparatePart,
  type SeparatePlace,
  type SeparatePoint,
  type SeparateReport,
  type SeparateRequest,
  type SeparateSelf,
  type SeparateSelfEvent,
  type SeparateWindowInfo,
  type SeparateWindowsApi,
  type SeparateWindowState,
  separateKey,
} from '../shared/separate-window';

export interface SeparateBridgeDeps {
  invokeIpc<T>(channel: string, ...args: unknown[]): Promise<T>;
  ipcRenderer: Pick<IpcRenderer, 'on' | 'removeListener' | 'send'>;
  /** The page's own pointer events: a prepared frame is let go with the pointer. */
  page: Pick<Window, 'addEventListener' | 'removeEventListener' | 'setTimeout'>;
}

export function separatePartArgument(argument: string): SeparatePart | null {
  if (!argument || argument === 'main') return null;
  try {
    return JSON.parse(decodeURIComponent(argument)) as SeparatePart;
  } catch {
    return null;
  }
}

export function createSeparateBridge(
  { invokeIpc, ipcRenderer, page }: SeparateBridgeDeps,
  part: SeparatePart | null,
  titleBar: SeparateSelf['titleBar'] = 'system'
): SeparateWindowsApi {
  const report = (message: SeparateReport): void => ipcRenderer.send(SEPARATE_IPC.report, message);
  const request = <T>(message: SeparateRequest): Promise<T> => invokeIpc<T>(SEPARATE_IPC.request, message);
  let handoverIds = 0;
  /** A handover that fails leaves the content with what it can read again. */
  const give = (id: number, handover: SeparateHandover | Promise<SeparateHandover>): void => {
    void Promise.resolve(handover)
      .catch((): SeparateHandover => ({}))
      .then((value) => report({ type: 'handover', id, handover: value }));
  };

  let dropPrepared: (() => void) | null = null;
  const used = (): void => {
    dropPrepared?.();
    dropPrepared = null;
  };
  const prepare = (next: SeparatePart): void => {
    used();
    // A click comes after its pointerup, in the same task: what it opens is asked for first.
    const letGo = (): void => {
      page.setTimeout(() => {
        if (!dropPrepared) return;
        used();
        report({ type: 'cancel' });
      }, 0);
    };
    page.addEventListener('pointerup', letGo, { capture: true });
    page.addEventListener('pointercancel', letGo, { capture: true });
    dropPrepared = () => {
      page.removeEventListener('pointerup', letGo, { capture: true });
      page.removeEventListener('pointercancel', letGo, { capture: true });
    };
    report({ type: 'prepare', part: next });
  };

  return {
    prepare,
    begin: (carry, handover) => {
      used();
      const id = ++handoverIds;
      const begun = request<SeparateBegun>({ type: 'begin', id, carry });
      give(id, handover);
      return begun;
    },
    move: (screen) => report({ type: 'move', screen }),
    aimed: (key, on) => report({ type: 'aimed', key, on }),
    drop: (place) => report({ type: 'drop', place }),
    cancel: () => {
      used();
      report({ type: 'cancel' });
    },
    open: (next, handover) => {
      used();
      const id = ++handoverIds;
      const opened = request<void>({ type: 'open', id, part: next, given: handover !== undefined });
      if (handover !== undefined) give(id, handover);
      return opened;
    },
    focus: (key) => report({ type: 'focus', key }),
    putBack: (key, place) => report({ type: 'putBack', key, place: place ?? null }),
    close: (key, keeps = false) => report({ type: 'close', key, keeps }),
    list: () => request<SeparateWindowInfo[]>({ type: 'list' }),
    on: (listener) => {
      const receive = (_event: unknown, event: SeparateEvent): void => listener(event);
      ipcRenderer.on(SEPARATE_IPC.event, receive);
      return () => {
        ipcRenderer.removeListener(SEPARATE_IPC.event, receive);
      };
    },
    studioStarts: {
      start: (start, input) => request({ type: 'studio-start', start, input }),
      answer: (start) => request({ type: 'studio-answer', start }),
      heard: (start) => report({ type: 'studio-heard', start }),
    },
    ...(part ? { self: createSelf(part, titleBar, report, request, ipcRenderer) } : {}),
  };
}

function createSelf(
  part: SeparatePart,
  titleBar: SeparateSelf['titleBar'],
  report: (message: SeparateReport) => void,
  request: <T>(message: SeparateRequest) => Promise<T>,
  ipcRenderer: SeparateBridgeDeps['ipcRenderer']
): SeparateSelf {
  let collect: (() => SeparateHandover | Promise<SeparateHandover>) | null = null;
  const handoverListeners = new Set<(handover: SeparateHandover) => void>();
  const stateListeners = new Set<(state: SeparateWindowState) => void>();
  const heldListeners = new Set<(part: SeparatePart, point: SeparatePoint | null) => void>();
  const panelListeners = new Set<(part: SeparatePart, handover: SeparateHandover, place: SeparatePlace) => void>();
  let state: SeparateWindowState | null = null;
  ipcRenderer.on(SEPARATE_IPC.self, (_event, message: SeparateSelfEvent) => {
    if (message.type === 'collect') {
      void Promise.resolve()
        .then(() => collect?.() ?? {})
        .catch((): SeparateHandover => ({}))
        .then((handover) => report({ type: 'self-collected', id: message.id, handover }));
    } else if (message.type === 'handover') {
      for (const listener of [...handoverListeners]) listener(message.handover);
    } else if (message.type === 'held') {
      for (const listener of [...heldListeners]) listener(message.part, message.point);
    } else if (message.type === 'panel') {
      for (const listener of [...panelListeners]) listener(message.part, message.handover, message.place);
    } else {
      state = message.state;
      for (const listener of [...stateListeners]) listener(message.state);
    }
  });
  return {
    key: separateKey(part),
    part,
    shows: () => request<SeparatePart>({ type: 'self-shows' }),
    become: (next, left) => report({ type: 'self-become', part: next, left }),
    handover: () => request<SeparateHandover>({ type: 'self-handover' }),
    picture: () => request<string | null>({ type: 'self-picture' }),
    live: () => report({ type: 'self-live' }),
    onCollect: (next) => {
      collect = next;
      return () => {
        if (collect === next) collect = null;
      };
    },
    onHandover: (listener) => {
      handoverListeners.add(listener);
      return () => {
        handoverListeners.delete(listener);
      };
    },
    onHeld: (listener) => {
      heldListeners.add(listener);
      return () => {
        heldListeners.delete(listener);
      };
    },
    onPanel: (listener) => {
      panelListeners.add(listener);
      return () => {
        panelListeners.delete(listener);
      };
    },
    tell: (message) => report({ type: 'self-tell', message }),
    putBack: () => report({ type: 'self-putBack' }),
    end: () => report({ type: 'self-end' }),
    toggleMaximize: () => report({ type: 'self-toggleMaximize' }),
    needs: (size) => report({ type: 'self-needs', size }),
    reload: () => report({ type: 'self-reload' }),
    titleBar,
    grab: () => report({ type: 'self-grab' }),
    letGo: () => report({ type: 'self-letGo' }),
    onState: (listener) => {
      if (state) listener(state);
      stateListeners.add(listener);
      return () => {
        stateListeners.delete(listener);
      };
    },
  };
}
