// The bridge `window.mixdogDesktop.separate` in main: this PC's main window asks for windows, a separate window for itself.
// Each is answered on its own lane alone, and only its main frame.
import type { BrowserWindow, IpcMainEvent, IpcMainInvokeEvent } from 'electron';

import {
  SEPARATE_IPC,
  type SeparateCarry,
  type SeparateHandover,
  type SeparateKind,
  type SeparateMessage,
  type SeparatePart,
  type SeparatePlace,
  type SeparatePoint,
  type SeparateReport,
  type SeparateRequest,
} from '../../shared/separate-window';
import { isBrowserTabId } from '../browser/part-views';
import type { DesktopIpcMain } from '../ipc';
import { requiredDesktopCapabilityRequest } from '../ipc-capability-request';
import type { SeparateWindows } from './registry';
import type { StudioStarts } from './studio-starts';

type Fields = Record<string, unknown>;

/** A page sent something of another shape than agreed. */
class SeparateMessageError extends TypeError {}

const refuse = (what: string): never => {
  throw new SeparateMessageError(`A separate window needs ${what}.`);
};

const fields = (value: unknown): Fields | null =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Fields) : null;

const text = (value: unknown): value is string => typeof value === 'string' && value.length > 0 && value.length <= 512;

const PANEL_KINDS: ReadonlySet<unknown> = new Set<SeparateKind>(['terminal', 'browser', 'visualize']);

/** The part named, with nothing else on it. */
export function requiredPart(value: unknown): SeparatePart {
  const part = fields(value) ?? refuse('a part');
  const { kind, sessionId, tabIds } = part;
  if (kind === 'settings' || kind === 'studio') return { kind };
  if (!text(sessionId)) return refuse('a session');
  if (kind === 'conversation') return { kind, sessionId };
  if (!PANEL_KINDS.has(kind)) return refuse('a known part');
  const tabId = (id: unknown): boolean => text(id) && (kind !== 'browser' || isBrowserTabId(id));
  if (tabIds !== undefined && !(Array.isArray(tabIds) && tabIds.length <= 100 && tabIds.every(tabId))) {
    return refuse('the ids of its tabs');
  }
  return { kind, sessionId, ...(tabIds?.length ? { tabIds } : {}) } as SeparatePart;
}

function requiredPoint(value: unknown): SeparatePoint {
  const { x, y } = fields(value) ?? {};
  if (typeof x !== 'number' || typeof y !== 'number' || !Number.isFinite(x) || !Number.isFinite(y)) {
    return refuse('a point');
  }
  return { x, y };
}

function requiredSize(value: unknown): { width: number; height: number } {
  const { width, height } = fields(value) ?? {};
  if (typeof width !== 'number' || typeof height !== 'number' || !(width > 0 && height > 0 && width + height < 1e5)) {
    return refuse('a size');
  }
  return { width, height };
}

function requiredCarry(value: unknown): SeparateCarry {
  const { part, grip, size, from } = fields(value) ?? {};
  return {
    part: requiredPart(part),
    grip: requiredPoint(grip),
    ...(size === undefined ? {} : { size: requiredSize(size) }),
    ...(from === undefined ? {} : { from: { ...requiredPoint(from), ...requiredSize(from) } }),
  };
}

const placeOf = (value: unknown): SeparatePlace | null => fields(value) as SeparatePlace | null;
const handoverOf = (value: unknown): SeparateHandover => fields(value) ?? {};
const requestId = (value: unknown): number => (typeof value === 'number' ? value : refuse('a request id'));

export interface SeparateIpcOptions {
  window: Pick<BrowserWindow, 'webContents'>;
  ipcMain: Pick<DesktopIpcMain, 'handle' | 'on'>;
  windows: SeparateWindows;
  starts: StudioStarts;
}

const startId = (value: unknown): string => (text(value) ? value : refuse('the id of a start'));

function guarded({ window, ipcMain, starts }: SeparateIpcOptions) {
  const own = (event: IpcMainInvokeEvent | IpcMainEvent): boolean =>
    event.sender === window.webContents && event.senderFrame === window.webContents.mainFrame;
  return {
    answer(listener: (request: SeparateRequest) => unknown): void {
      ipcMain.handle(SEPARATE_IPC.request, (event, request) => {
        if (!own(event) || !fields(request)) throw new Error('IPC call rejected.');
        const asked = request as SeparateRequest;
        if (asked.type === 'studio-start') {
          const { args } = requiredDesktopCapabilityRequest({ capability: 'startMediaJob', args: [asked.input] });
          return starts.start(startId(asked.start), args?.[0]);
        }
        if (asked.type === 'studio-answer') return starts.answer(startId(asked.start));
        return listener(asked);
      });
    },
    listen(listener: (report: SeparateReport) => void): void {
      ipcMain.on(SEPARATE_IPC.report, (event, report: unknown) => {
        if (!own(event) || !fields(report)) return;
        const told = report as SeparateReport;
        try {
          if (told.type === 'studio-heard') starts.heard(startId(told.start));
          else listener(told);
        } catch (error) {
          // A report has no answer to carry the refusal, and an error thrown here would be the whole app's.
          if (!(error instanceof SeparateMessageError)) throw error;
          console.error(error.message);
        }
      });
    },
  };
}

/** The main window's half. */
export function registerSeparateMainIpc(options: SeparateIpcOptions): void {
  const { windows } = options;
  const lane = guarded(options);
  lane.answer((request) => {
    if (request.type === 'begin') return windows.begin(requestId(request.id), requiredCarry(request.carry));
    if (request.type === 'open') {
      return windows.open(requestId(request.id), requiredPart(request.part), request.given === true);
    }
    if (request.type === 'list') return windows.list();
    throw new Error('IPC call rejected.');
  });
  lane.listen((report) => {
    switch (report.type) {
      case 'prepare':
        windows.prepare(requiredPart(report.part));
        break;
      case 'handover':
        windows.handover(requestId(report.id), handoverOf(report.handover));
        break;
      case 'move':
        windows.move(requiredPoint(report.screen));
        break;
      case 'aimed':
        windows.aimed(String(report.key), report.on === true);
        break;
      case 'drop':
        windows.drop(placeOf(report.place));
        break;
      case 'cancel':
        windows.cancel();
        break;
      case 'focus':
        windows.focus(String(report.key));
        break;
      case 'putBack':
        void windows.putBack(String(report.key), placeOf(report.place));
        break;
      case 'close':
        void windows.end(String(report.key), report.keeps === true);
        break;
    }
  });
}

/** A separate window's half: itself. */
export function registerSeparateSelfIpc(options: SeparateIpcOptions): void {
  const { own } = options.windows;
  const lane = guarded(options);
  const id = options.window.webContents.id;
  lane.answer((request) => {
    if (request.type === 'self-shows') return own.shows(id);
    if (request.type === 'self-handover') return own.handover(id);
    if (request.type === 'self-picture') return own.picture(id);
    throw new Error('IPC call rejected.');
  });
  lane.listen((report) => {
    switch (report.type) {
      case 'self-live':
        own.live(id);
        break;
      case 'self-become':
        own.become(id, requiredPart(report.part), fields(report.left));
        break;
      case 'self-collected':
        own.collected(id, requestId(report.id), handoverOf(report.handover));
        break;
      case 'self-tell': {
        const { name, detail, raise } = (fields(report.message) ?? {}) as Partial<SeparateMessage>;
        if (text(name)) own.tell(id, { name, detail, ...(raise === true ? { raise } : {}) });
        break;
      }
      case 'self-putBack':
        own.putBack(id);
        break;
      case 'self-end':
        own.end(id);
        break;
      case 'self-toggleMaximize':
        own.toggleMaximize(id);
        break;
      case 'self-needs':
        own.needs(id, report.size === null ? null : requiredSize(report.size));
        break;
      case 'self-reload':
        void own.reload(id);
        break;
      case 'self-grab':
        own.grab(id);
        break;
      case 'self-letGo':
        own.letGo(id);
        break;
    }
  });
}
